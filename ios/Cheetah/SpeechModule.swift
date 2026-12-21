import AVFoundation
import Speech

/**
 `speech` module: speech to text, for voice search and dictation.

 Calls:
   `start` {locale?, pause_ends?}
                       listen (asking for the microphone and speech
                       recognition the first time); `locale` like "en-CA",
                       default the phone's. `pause_ends` (default true): a
                       pause in speaking ends the phrase; false listens
                       until `stop`, as a voice message records
   `stop`              finish: the words so far become the result
   `cancel`            stop without a result

 Events (`{"module":"speech","method":...}`):
   `started`           listening
   `partial` {text}    the words so far, as they're recognised
   `level` {level}     how loud, 0 to 1, about ten times a second
   `final` {text}      the result: after a pause in speaking, or `stop`
                       (text is empty when nothing was heard)
   `error` {error}     `permission_denied`, `unavailable`, or a message

 cheetah.toml's `speech` permission adds the two usage strings iOS asks
 with. Recognition is Apple's (on the device when it can be).
 */
final class SpeechModule: NSObject, CheetahApiModule {
    static let moduleName = "speech"

    /// A pause this long after some words ends the phrase.
    private static let pauseSeconds = 1.4
    /// Nothing heard this long after starting: give up.
    private static let silentSeconds = 6.0
    /// No phrase runs longer (until `stop`: a voice message's limit).
    private static let maxSeconds = 30.0
    private static let maxRecordingSeconds = 60.0

    private let context: ModuleContext
    private let engine = AVAudioEngine()
    private var recognizer: SFSpeechRecognizer?
    private var request: SFSpeechAudioBufferRecognitionRequest?
    private var task: SFSpeechRecognitionTask?
    private var text = ""
    private var listening = false
    private var pauseTimer: Timer?
    private var limitTimer: Timer?
    private var lastLevel = Date.distantPast
    /// A pause ends the phrase (else only `stop` does).
    private var pauseEnds = true

    init(context: ModuleContext) {
        self.context = context
        super.init()
    }

    func invoke(_ method: String, args: [String: Any]) -> Bool {
        switch method {
        case "start":
            pauseEnds = (args["pause_ends"] as? Bool) ?? true
            start(locale: args["locale"] as? String)
        case "stop":
            finish()
        case "cancel":
            teardown()
        default:
            return false
        }
        return true
    }

    func dispose() {
        teardown()
    }

    // MARK: Permissions, then listening

    private func start(locale: String?) {
        teardown()
        SFSpeechRecognizer.requestAuthorization { [weak self] status in
            DispatchQueue.main.async {
                guard let self else { return }
                guard status == .authorized else {
                    self.fail(status == .denied || status == .restricted ? "permission_denied" : "unavailable")
                    return
                }
                AVAudioSession.sharedInstance().requestRecordPermission { granted in
                    DispatchQueue.main.async {
                        if granted {
                            self.listen(locale: locale)
                        } else {
                            self.fail("permission_denied")
                        }
                    }
                }
            }
        }
    }

    private func listen(locale: String?) {
        let recognizer = locale.map { SFSpeechRecognizer(locale: Locale(identifier: $0)) } ?? SFSpeechRecognizer()
        guard let recognizer, recognizer.isAvailable else {
            fail("unavailable")
            return
        }
        self.recognizer = recognizer
        let request = SFSpeechAudioBufferRecognitionRequest()
        request.shouldReportPartialResults = true
        request.taskHint = .search
        if #available(iOS 16, *) {
            request.addsPunctuation = false
        }
        if recognizer.supportsOnDeviceRecognition {
            request.requiresOnDeviceRecognition = true
        }
        self.request = request

        do {
            let session = AVAudioSession.sharedInstance()
            try session.setCategory(.record, mode: .measurement, options: .duckOthers)
            try session.setActive(true, options: .notifyOthersOnDeactivation)
            let input = engine.inputNode
            let format = input.outputFormat(forBus: 0)
            input.removeTap(onBus: 0)
            input.installTap(onBus: 0, bufferSize: 1024, format: format) { [weak self] buffer, _ in
                self?.request?.append(buffer)
                self?.report(level: buffer)
            }
            engine.prepare()
            try engine.start()
        } catch {
            fail(error.localizedDescription)
            return
        }

        text = ""
        listening = true
        task = recognizer.recognitionTask(with: request) { [weak self] result, error in
            DispatchQueue.main.async {
                guard let self, self.listening else { return }
                if let result {
                    let heard = result.bestTranscription.formattedString
                    if heard != self.text {
                        self.text = heard
                        self.context.emit("speech", "partial", ["text": heard])
                        if self.pauseEnds {
                            self.waitForPause(Self.pauseSeconds)
                        }
                    }
                    if result.isFinal {
                        self.finish()
                        return
                    }
                }
                if error != nil {
                    // Ended without words (or the recognizer gave up): what
                    // was heard is the result.
                    self.finish()
                }
            }
        }
        context.emit("speech", "started")
        if pauseEnds {
            waitForPause(Self.silentSeconds)
        }
        let limit = pauseEnds ? Self.maxSeconds : Self.maxRecordingSeconds
        limitTimer = Timer.scheduledTimer(withTimeInterval: limit, repeats: false) { [weak self] _ in
            self?.finish()
        }
    }

    /// Finish after `seconds` with nothing new.
    private func waitForPause(_ seconds: TimeInterval) {
        pauseTimer?.invalidate()
        pauseTimer = Timer.scheduledTimer(withTimeInterval: seconds, repeats: false) { [weak self] _ in
            self?.finish()
        }
    }

    /// Loudness from the microphone (audio thread), about ten times a second.
    private func report(level buffer: AVAudioPCMBuffer) {
        guard let samples = buffer.floatChannelData?[0], buffer.frameLength > 0 else { return }
        let now = Date()
        guard now.timeIntervalSince(lastLevel) > 0.1 else { return }
        lastLevel = now
        var sum: Float = 0
        for i in 0..<Int(buffer.frameLength) {
            sum += samples[i] * samples[i]
        }
        let rms = sqrt(sum / Float(buffer.frameLength))
        // -50 dB (quiet room) to -10 dB (speaking close) as 0 to 1.
        let decibels = 20 * log10(max(rms, 0.000_01))
        let level = min(1, max(0, (decibels + 50) / 40))
        context.emit("speech", "level", ["level": Double(level)])
    }

    // MARK: Ending

    private func finish() {
        guard listening else { return }
        let heard = text.trimmingCharacters(in: .whitespacesAndNewlines)
        teardown()
        context.emit("speech", "final", ["text": heard])
    }

    private func fail(_ error: String) {
        teardown()
        context.emit("speech", "error", ["error": error])
    }

    private func teardown() {
        listening = false
        pauseTimer?.invalidate()
        limitTimer?.invalidate()
        pauseTimer = nil
        limitTimer = nil
        if engine.isRunning {
            engine.stop()
        }
        engine.inputNode.removeTap(onBus: 0)
        request?.endAudio()
        task?.cancel()
        task = nil
        request = nil
        recognizer = nil
        try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
    }
}
