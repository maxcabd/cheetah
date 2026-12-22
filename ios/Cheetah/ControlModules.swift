import AVFoundation
import UIKit
import WebKit

/*
 Dialogs, pickers, and the switch / slider / spinner / webview views.
 Contracts: runtime::platform::{dialog, picker} and runtime::platform::controls.
 */

private func nativeConfig(_ props: [String: Any]) -> [String: Any] {
    guard
        let text = props["nativeProps"] as? String,
        let data = text.data(using: .utf8),
        let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
    else {
        return [:]
    }
    return object
}

private func double(_ value: Any?, _ fallback: Double) -> Double {
    (value as? NSNumber)?.doubleValue ?? fallback
}

// MARK: - dialog

final class DialogModule: CheetahApiModule {
    static let moduleName = "dialog"
    private let context: ModuleContext

    init(context: ModuleContext) {
        self.context = context
    }

    func invoke(_ method: String, args: [String: Any]) -> Bool {
        guard method == "alert" || method == "actionSheet", let presenter = context.topController else {
            return false
        }
        let id = args["id"] as? String ?? ""
        let destructive = (args["destructive"] as? NSNumber)?.intValue
        let sheet = method == "actionSheet"
        let labels = (args[sheet ? "options" : "buttons"] as? [String]) ?? (sheet ? [] : ["OK"])
        let title = (args["title"] as? String).flatMap { $0.isEmpty ? nil : $0 }
        let message = (args["message"] as? String).flatMap { $0.isEmpty ? nil : $0 }
        let alert = UIAlertController(
            title: title,
            message: message,
            preferredStyle: sheet ? .actionSheet : .alert
        )
        let result = { [context = self.context] (index: Int) in
            context.emit("dialog", "result", ["id": id, "index": index])
        }
        for (index, label) in labels.enumerated() {
            let style: UIAlertAction.Style = index == destructive ? .destructive : .default
            alert.addAction(UIAlertAction(title: label, style: style) { _ in result(index) })
        }
        if sheet {
            alert.addAction(UIAlertAction(title: "Cancel", style: .cancel) { _ in result(-1) })
            // iPad presents action sheets as popovers.
            if let popover = alert.popoverPresentationController {
                popover.sourceView = presenter.view
                popover.sourceRect = CGRect(x: presenter.view.bounds.midX, y: presenter.view.bounds.maxY, width: 0, height: 0)
            }
        }
        presenter.present(alert, animated: true)
        return true
    }
}

// MARK: - picker

final class PickerModule: CheetahApiModule {
    static let moduleName = "picker"
    private let context: ModuleContext

    init(context: ModuleContext) {
        self.context = context
    }

    func invoke(_ method: String, args: [String: Any]) -> Bool {
        guard method == "date", let presenter = context.topController else {
            return false
        }
        let id = args["id"] as? String ?? ""
        let mode = args["mode"] as? String ?? "date"
        let picker = UIDatePicker()
        switch mode {
        case "time":
            picker.datePickerMode = .time
            picker.preferredDatePickerStyle = .wheels
        case "datetime":
            picker.datePickerMode = .dateAndTime
            picker.preferredDatePickerStyle = .inline
        default:
            picker.datePickerMode = .date
            picker.preferredDatePickerStyle = .inline
        }
        if let value = args["value"] as? String, let date = Self.parse(value) {
            picker.date = date
        }
        let controller = DatePickerController(picker: picker) { [context = self.context] date in
            if let date {
                context.emit("picker", "result", ["id": id, "value": Self.format(date, mode: mode)])
            } else {
                context.emit("picker", "result", ["id": id, "cancelled": true])
            }
        }
        let navigation = UINavigationController(rootViewController: controller)
        if let sheet = navigation.sheetPresentationController {
            sheet.detents = [.medium(), .large()]
        }
        presenter.present(navigation, animated: true)
        return true
    }

    private static func formatter(_ format: String) -> DateFormatter {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.dateFormat = format
        return formatter
    }

    static func parse(_ value: String) -> Date? {
        for format in ["yyyy-MM-dd'T'HH:mm", "yyyy-MM-dd", "HH:mm"] {
            if let date = formatter(format).date(from: value) {
                if format == "HH:mm" {
                    let parts = Calendar.current.dateComponents([.hour, .minute], from: date)
                    return Calendar.current.date(bySettingHour: parts.hour ?? 0, minute: parts.minute ?? 0, second: 0, of: Date())
                }
                return date
            }
        }
        return nil
    }

    static func format(_ date: Date, mode: String) -> String {
        switch mode {
        case "time": return formatter("HH:mm").string(from: date)
        case "datetime": return formatter("yyyy-MM-dd'T'HH:mm").string(from: date)
        default: return formatter("yyyy-MM-dd").string(from: date)
        }
    }
}

private final class DatePickerController: UIViewController, UIAdaptivePresentationControllerDelegate {
    private let picker: UIDatePicker
    private var finish: ((Date?) -> Void)?

    init(picker: UIDatePicker, finish: @escaping (Date?) -> Void) {
        self.picker = picker
        self.finish = finish
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .systemBackground
        picker.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(picker)
        NSLayoutConstraint.activate([
            picker.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor, constant: 8),
            picker.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 8),
            picker.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -8),
        ])
        navigationItem.leftBarButtonItem = UIBarButtonItem(
            barButtonSystemItem: .cancel, target: self, action: #selector(cancel)
        )
        navigationItem.rightBarButtonItem = UIBarButtonItem(
            barButtonSystemItem: .done, target: self, action: #selector(done)
        )
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        navigationController?.presentationController?.delegate = self
    }

    @objc private func cancel() {
        complete(nil)
    }

    @objc private func done() {
        complete(picker.date)
    }

    /// Swiped down: same as Cancel.
    func presentationControllerDidDismiss(_ presentationController: UIPresentationController) {
        finish?(nil)
        finish = nil
    }

    private func complete(_ date: Date?) {
        let finish = self.finish
        self.finish = nil
        dismiss(animated: true) {
            finish?(date)
        }
    }
}

// MARK: - views

/// `native("switch")`: {"value": bool, "tint": "#hex"}; sends `change` "true"/"false".
final class SwitchViewModule: NSObject, CheetahViewModule {
    static let viewName = "switch"
    private weak var owner: NativeModuleHostView?
    private let toggle = UISwitch()
    var nativeView: UIView { toggle }

    init(owner: NativeModuleHostView) {
        self.owner = owner
        super.init()
        toggle.addTarget(self, action: #selector(changed), for: .valueChanged)
    }

    func apply(props: [String: Any]) {
        let config = nativeConfig(props)
        toggle.setOn(config["value"] as? Bool ?? false, animated: true)
        if let tint = config["tint"] as? String {
            toggle.onTintColor = UIColor(hex: tint)
        }
    }

    @objc private func changed() {
        owner?.event("change", toggle.isOn ? "true" : "false")
    }
}

/// `native("slider")`: {"value", "min", "max", "step"}; sends `change` with the value.
final class SliderViewModule: NSObject, CheetahViewModule {
    static let viewName = "slider"
    private weak var owner: NativeModuleHostView?
    private let slider = UISlider()
    private var step = 0.0
    var nativeView: UIView { slider }

    init(owner: NativeModuleHostView) {
        self.owner = owner
        super.init()
        slider.addTarget(self, action: #selector(changed), for: .valueChanged)
    }

    func apply(props: [String: Any]) {
        let config = nativeConfig(props)
        slider.minimumValue = Float(double(config["min"], 0))
        slider.maximumValue = Float(double(config["max"], 1))
        step = double(config["step"], 0)
        if !slider.isTracking {
            slider.value = Float(double(config["value"], Double(slider.minimumValue)))
        }
    }

    @objc private func changed() {
        var value = Double(slider.value)
        if step > 0 {
            value = (value / step).rounded() * step
        }
        owner?.event("change", String(value))
    }
}

/// `native("spinner")`: {"color": "#hex"}.
final class SpinnerViewModule: NSObject, CheetahViewModule {
    static let viewName = "spinner"
    private let spinner = UIActivityIndicatorView(style: .medium)
    var nativeView: UIView { spinner }

    init(owner: NativeModuleHostView) {
        super.init()
        spinner.startAnimating()
    }

    func apply(props: [String: Any]) {
        if let color = nativeConfig(props)["color"] as? String {
            spinner.color = UIColor(hex: color)
        }
    }
}

/// `native("webview")`: {"url"} or {"html"}; sends `load` with the URL when a
/// page finishes. Links stay inside the view. Video plays in the page and
/// may start on its own (a player that autoplays, like TikTok's), not in
/// a separate full-screen player after a tap. "interactive": false leaves
/// touches to what's under it (a muted video over a photo). "aspect":
/// width / height of what the page shows (9 / 16 for a vertical video):
/// the page is laid out at that shape, filling the view, and cut to it,
/// as a photo fills its frame. It identifies as Safari: some players
/// (TikTok's) only ever show "loading" in an app's browser.
final class WebViewModule: NSObject, CheetahViewModule, WKNavigationDelegate {
    static let viewName = "webview"
    private weak var owner: NativeModuleHostView?
    private let web: WKWebView = {
        let configuration = WKWebViewConfiguration()
        configuration.allowsInlineMediaPlayback = true
        configuration.mediaTypesRequiringUserActionForPlayback = []
        let web = WKWebView(frame: .zero, configuration: configuration)
        web.isOpaque = false
        web.backgroundColor = .black
        web.scrollView.backgroundColor = .black
        web.scrollView.isScrollEnabled = false
        web.customUserAgent =
            "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1"
        return web
    }()
    private let crop = CropView()
    private var loaded: String?
    var nativeView: UIView { crop }

    init(owner: NativeModuleHostView) {
        self.owner = owner
        super.init()
        web.navigationDelegate = self
        crop.content = web
    }

    func apply(props: [String: Any]) {
        let config = nativeConfig(props)
        let interactive = config["interactive"] as? Bool ?? true
        web.isUserInteractionEnabled = interactive
        crop.isUserInteractionEnabled = interactive
        crop.aspect = (config["aspect"] as? NSNumber).map { CGFloat($0.doubleValue) } ?? 0
        let url = config["url"] as? String ?? ""
        let html = config["html"] as? String ?? ""
        let source = url.isEmpty ? html : url
        guard source != loaded else {
            return
        }
        loaded = source
        if let target = URL(string: url), !url.isEmpty {
            web.load(URLRequest(url: target))
        } else {
            web.loadHTMLString(html, baseURL: nil)
        }
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        owner?.event("load", webView.url?.absoluteString ?? "")
    }

    func destroy() {
        web.stopLoading()
        web.navigationDelegate = nil
    }
}

/// Holds a view at `aspect` (width / height), filling its bounds and cut
/// to them; without one, the bounds exactly.
private final class CropView: UIView {
    var aspect: CGFloat = 0 {
        didSet { if aspect != oldValue { setNeedsLayout() } }
    }
    var content: UIView? {
        didSet {
            oldValue?.removeFromSuperview()
            if let content { addSubview(content) }
        }
    }

    override init(frame: CGRect) {
        super.init(frame: frame)
        clipsToBounds = true
        backgroundColor = .black
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        guard let content else { return }
        guard aspect > 0, bounds.width > 0, bounds.height > 0 else {
            content.frame = bounds
            return
        }
        var size = CGSize(width: bounds.width, height: bounds.width / aspect)
        if size.height < bounds.height {
            size = CGSize(width: bounds.height * aspect, height: bounds.height)
        }
        content.frame = CGRect(
            x: (bounds.width - size.width) / 2,
            y: (bounds.height - size.height) / 2,
            width: size.width,
            height: size.height
        )
    }
}

/// `native("video")`: plays a video file or URL, filling the view (cut to
/// it, as a photo fills its frame). native_props:
///   src: the video's URL (https://, or a file path)
///   muted: true (default) plays without sound and leaves the phone's
///     audio alone; false plays with sound (as playback, so it isn't
///     silenced by the ringer switch)
///   loop: true (default) plays it over and over
///   fit: true shows it whole, letterboxed, instead of filling the view
///   interactive: false (default) leaves touches to what's under it (a
///     video over a photo pager); true lets a tap pause and play it
/// Plays as it appears, and stops when it goes.
final class VideoViewModule: NSObject, CheetahViewModule {
    static let viewName = "video"
    private let view = PlayerView()
    private let player = AVQueuePlayer()
    private var looper: AVPlayerLooper?
    private var src: String?
    var nativeView: UIView { view }

    init(owner: NativeModuleHostView) {
        super.init()
        view.backgroundColor = .black
        view.playerLayer.player = player
        view.playerLayer.videoGravity = .resizeAspectFill
        view.isUserInteractionEnabled = false
        view.onTap = { [weak self] in
            guard let self else { return }
            if self.player.timeControlStatus == .paused { self.player.play() } else { self.player.pause() }
        }
        player.preventsDisplaySleepDuringVideoPlayback = false
    }

    func apply(props: [String: Any]) {
        let config = nativeConfig(props)
        let muted = config["muted"] as? Bool ?? true
        player.isMuted = muted
        if !muted {
            try? AVAudioSession.sharedInstance().setCategory(.playback, mode: .moviePlayback)
            try? AVAudioSession.sharedInstance().setActive(true)
        }
        view.playerLayer.videoGravity = (config["fit"] as? Bool ?? false) ? .resizeAspect : .resizeAspectFill
        view.isUserInteractionEnabled = config["interactive"] as? Bool ?? false
        let source = config["src"] as? String ?? ""
        guard source != src else { return }
        src = source
        let url = source.hasPrefix("/") ? URL(fileURLWithPath: source) : URL(string: source)
        guard let url else { return }
        let item = AVPlayerItem(url: url)
        player.removeAllItems()
        looper = nil
        if config["loop"] as? Bool ?? true {
            looper = AVPlayerLooper(player: player, templateItem: item)
        } else {
            player.insert(item, after: nil)
        }
        player.play()
    }

    func destroy() {
        player.pause()
        player.removeAllItems()
        looper = nil
    }
}

private final class PlayerView: UIView {
    override class var layerClass: AnyClass { AVPlayerLayer.self }
    var playerLayer: AVPlayerLayer { layer as! AVPlayerLayer }
    var onTap: (() -> Void)?

    override init(frame: CGRect) {
        super.init(frame: frame)
        addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(tapped)))
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    @objc private func tapped() {
        onTap?()
    }
}
