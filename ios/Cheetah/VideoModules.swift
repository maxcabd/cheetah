import AVFoundation
import UIKit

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
