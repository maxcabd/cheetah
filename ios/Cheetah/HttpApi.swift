import Foundation

/**
 `http` module (Rust: `runtime::http`).

 `request` args: `{id, method, url, headers, body?, timeoutMs, stream?}`.
 Answers with `{"module":"http","method":"response","id",ok,status,headers,body,error?}`.
 `ok` is transport success; 4xx/5xx still arrive with `ok: true`.

 With `stream: true` the body arrives as it's received, in
 `{"module":"http","method":"chunk","id",status,text}` events (split anywhere
 but inside a character), then the response with an empty body. The timeout
 is then the longest wait for more, not for the whole body.
 Called and answered on the main queue.
 */
final class HttpApi: NSObject, URLSessionDataDelegate {
    private let session = URLSession(configuration: .default)
    private lazy var streamSession = URLSession(
        configuration: .default, delegate: self, delegateQueue: .main
    )
    private var tasks: [Int64: URLSessionTask] = [:]
    /// Streamed requests: what's arrived of each, by task.
    private var streams: [Int: Stream] = [:]
    private let emit: (String, [String: Any]) -> Void

    private struct Stream {
        let id: Int64
        var status = 0
        var headers: [String: String] = [:]
        /// The start of a character whose other bytes haven't arrived.
        var pending = Data()
    }

    init(emit: @escaping (String, [String: Any]) -> Void) {
        self.emit = emit
    }

    func invoke(_ method: String, args: [String: Any]) -> Bool {
        switch method {
        case "request":
            request(args)
            return true
        case "cancel":
            if let id = (args["id"] as? NSNumber)?.int64Value {
                tasks[id]?.cancel()
            }
            return true
        default:
            return false
        }
    }

    func dispose() {
        session.invalidateAndCancel()
        streamSession.invalidateAndCancel()
        tasks.removeAll()
        streams.removeAll()
    }

    private func request(_ args: [String: Any]) {
        let id = (args["id"] as? NSNumber)?.int64Value ?? 0
        guard
            let raw = args["url"] as? String,
            let url = URL(string: raw),
            url.scheme != nil
        else {
            emit("response", ["id": id, "ok": false, "error": "invalid_url"])
            return
        }

        var request = URLRequest(url: url)
        request.httpMethod = (args["method"] as? String ?? "GET").uppercased()
        let timeoutMs = (args["timeoutMs"] as? NSNumber)?.doubleValue ?? 30_000
        request.timeoutInterval = timeoutMs / 1000
        if let headers = args["headers"] as? [String: Any] {
            for (name, value) in headers {
                if let value = value as? String {
                    request.setValue(value, forHTTPHeaderField: name)
                }
            }
        }
        if let body = args["body"] as? String {
            request.httpBody = Data(body.utf8)
        }
        // An upload: the file is the body, read from disk as it's sent.
        let bodyFile = (args["bodyFile"] as? String).map { URL(fileURLWithPath: $0) }

        if (args["stream"] as? Bool) == true {
            let task = streamSession.dataTask(with: request)
            streams[task.taskIdentifier] = Stream(id: id)
            tasks[id] = task
            task.resume()
            return
        }

        let finished: @Sendable (Data?, URLResponse?, Error?) -> Void = { [weak self] data, response, error in
            var payload: [String: Any] = ["id": id]
            if let error {
                payload["ok"] = false
                payload["error"] = HttpApi.code(for: error)
            } else if let http = response as? HTTPURLResponse {
                payload["ok"] = true
                payload["status"] = http.statusCode
                payload["headers"] = HttpApi.headers(of: http)
                payload["body"] = String(decoding: data ?? Data(), as: UTF8.self)
            } else {
                payload["ok"] = false
                payload["error"] = "network"
            }

            let result = payload
            DispatchQueue.main.async {
                guard let self else { return }
                self.tasks[id] = nil
                self.emit("response", result)
            }
        }
        let task: URLSessionTask
        if let bodyFile {
            task = session.uploadTask(with: request, fromFile: bodyFile, completionHandler: finished)
        } else {
            task = session.dataTask(with: request, completionHandler: finished)
        }
        tasks[id] = task
        task.resume()
    }

    // MARK: Streamed requests (delegate callbacks, on the main queue)

    func urlSession(
        _ session: URLSession,
        dataTask: URLSessionDataTask,
        didReceive response: URLResponse,
        completionHandler: @escaping (URLSession.ResponseDisposition) -> Void
    ) {
        if let http = response as? HTTPURLResponse {
            streams[dataTask.taskIdentifier]?.status = http.statusCode
            streams[dataTask.taskIdentifier]?.headers = HttpApi.headers(of: http)
        }
        completionHandler(.allow)
    }

    func urlSession(_ session: URLSession, dataTask: URLSessionDataTask, didReceive data: Data) {
        guard var stream = streams[dataTask.taskIdentifier] else { return }
        var bytes = stream.pending
        bytes.append(data)
        let whole = HttpApi.wholeCharacters(in: bytes)
        stream.pending = bytes.subdata(in: whole..<bytes.count)
        streams[dataTask.taskIdentifier] = stream
        guard whole > 0 else { return }
        let text = String(decoding: bytes.subdata(in: 0..<whole), as: UTF8.self)
        emit("chunk", ["id": stream.id, "status": stream.status, "text": text])
    }

    func urlSession(_ session: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        guard let stream = streams.removeValue(forKey: task.taskIdentifier) else { return }
        tasks[stream.id] = nil
        var payload: [String: Any] = ["id": stream.id]
        if let error {
            payload["ok"] = false
            payload["error"] = HttpApi.code(for: error)
        } else {
            // Bytes that never made a character, as the plain path would.
            if !stream.pending.isEmpty {
                let text = String(decoding: stream.pending, as: UTF8.self)
                emit("chunk", ["id": stream.id, "status": stream.status, "text": text])
            }
            payload["ok"] = true
            payload["status"] = stream.status
            payload["headers"] = stream.headers
            payload["body"] = ""
        }
        emit("response", payload)
    }

    /// How many of `bytes` are whole UTF-8 characters: all but the start of
    /// one cut off at the end.
    static func wholeCharacters(in bytes: Data) -> Int {
        let count = bytes.count
        // A character is at most 4 bytes: look back at most 3 for its start.
        var back = 1
        while back <= min(3, count) {
            let byte = bytes[bytes.startIndex + count - back]
            if byte & 0b1100_0000 != 0b1000_0000 {
                // Its start: how long it is, and whether all of it is here.
                let length: Int
                switch byte {
                case 0b1111_0000...: length = 4
                case 0b1110_0000...: length = 3
                case 0b1100_0000...: length = 2
                default: length = 1
                }
                return length > back ? count - back : count
            }
            back += 1
        }
        return count
    }

    private static func headers(of response: HTTPURLResponse) -> [String: String] {
        var headers: [String: String] = [:]
        for (name, value) in response.allHeaderFields {
            if let name = name as? String {
                headers[name.lowercased()] = "\(value)"
            }
        }
        return headers
    }

    private static func code(for error: Error) -> String {
        guard let urlError = error as? URLError else {
            return "network"
        }
        switch urlError.code {
        case .timedOut:
            return "timeout"
        case .cancelled:
            return "cancelled"
        case .badURL, .unsupportedURL:
            return "invalid_url"
        default:
            return "network"
        }
    }
}
