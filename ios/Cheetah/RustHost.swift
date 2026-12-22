import CoreText
import MapKit
import UIKit

private let cheetahOpsCallback: @convention(c) (
    UnsafePointer<UInt8>?,
    Int,
    UnsafeMutableRawPointer?
) -> Void = { bytes, length, context in
    guard let bytes, length > 0, let context else {
        return
    }
    let hostContext = Unmanaged<HostContext>.fromOpaque(context).takeUnretainedValue()
    hostContext.host?.onOps(Data(bytes: bytes, count: length))
}

private let cheetahMeasureCallback: @convention(c) (
    UnsafePointer<CChar>?,
    Float,
    Int32,
    Float,
    UnsafeMutablePointer<Float>?,
    UnsafeMutablePointer<Float>?,
    UnsafeMutableRawPointer?
) -> Void = { text, size, bold, maxWidth, outWidth, outHeight, context in
    guard let text, let outWidth, let outHeight, let context else {
        return
    }
    let hostContext = Unmanaged<HostContext>.fromOpaque(context).takeUnretainedValue()
    let measured = hostContext.measure(
        text: String(cString: text),
        size: CGFloat(size),
        bold: bold != 0,
        family: nil,
        maxWidth: CGFloat(maxWidth)
    )
    outWidth.pointee = Float(measured.width)
    outHeight.pointee = Float(measured.height)
}

private let cheetahMeasureBatchCallback: @convention(c) (
    UnsafePointer<UInt8>?,
    Int,
    UnsafeMutablePointer<Float>?,
    Int,
    UnsafeMutableRawPointer?
) -> Void = { bytes, length, out, outLength, context in
    guard let bytes, length > 0, let out, outLength > 0, let context else {
        return
    }
    let hostContext = Unmanaged<HostContext>.fromOpaque(context).takeUnretainedValue()
    let values = hostContext.measureBatch(Data(bytes: bytes, count: length))
    for index in 0..<min(values.count, outLength) {
        out[index] = values[index]
    }
}

private final class HostContext {
    weak var host: RustHost?

    func measureBatch(_ data: Data) -> [Float] {
        var reader = WireReader(data: data)
        guard let count = reader.u32() else {
            return []
        }
        var result: [Float] = []
        result.reserveCapacity(Int(count) * 2)
        for _ in 0..<count {
            guard
                let text = reader.string(),
                let size = reader.f32(),
                let bold = reader.u8(),
                let width = reader.f32(),
                let family = reader.string()
            else {
                return result
            }
            let measured = measure(
                text: text,
                size: CGFloat(size),
                bold: bold != 0,
                family: family.isEmpty ? nil : family,
                maxWidth: CGFloat(width)
            )
            result.append(Float(measured.width))
            result.append(Float(measured.height))
        }
        return result
    }

    /// In the font the text is drawn in (`family`, a view's `font=`; nil
    /// for the system font), so Satoshi text is neither cut off nor given
    /// room it doesn't use.
    func measure(text: String, size: CGFloat, bold: Bool, family: String?, maxWidth: CGFloat) -> CGSize {
        let font = RustHost.font(size: max(size, 1), bold: bold, family: family)
        let attributed = NSAttributedString(string: text, attributes: [.font: font])
        let framesetter = CTFramesetterCreateWithAttributedString(attributed as CFAttributedString)
        var fitRange = CFRange()
        let limit = max(maxWidth, 1)
        let measured = CTFramesetterSuggestFrameSizeWithConstraints(
            framesetter,
            CFRange(location: 0, length: 0),
            nil,
            CGSize(width: limit, height: .greatestFiniteMagnitude),
            &fitRange
        )
        return CGSize(
            width: ceil(min(measured.width, limit)) + 1,
            height: ceil(measured.height)
        )
    }
}

private let cheetahImageCache = NSCache<NSURL, UIImage>()

private final class NodeTag {
    let id: UInt32
    let kind: String

    weak var view: UIView?
    var container: UIView?
    weak var scrollView: UIScrollView?
    var contentHeight: CGFloat = 0
    var contentWidth: CGFloat = 0
    var pendingScrollTo: CGFloat?
    var lastScrollTo: CGFloat?
    var lastValue: String?
    var updating = false
    var mapProps: [String: Any]?
    var imageSource: String?
    var tapRecognizer: UITapGestureRecognizer?
    var source: String?
    var native: String?
    var props: WireProps?
    var animate = false
    // Motion: animation timing and gestures.
    var transitionMs: Double = 200
    var spring = false
    var gestures: GestureRelay?
    /// `drag`: the view follows a finger between snaps (Gestures.swift).
    var drag: DragRelay?
    var lastPage: Int = -1
    var paged = false
    /// `page_scale`: scale of a page one page from center (1: none).
    var pageScale: CGFloat = 1

    /// Shown in its own presented screen, not inside its parent: the sheet,
    /// and pages (`native "page"`).
    var isSheet: Bool {
        kind == "sheet" || native == "sheet" || native == "page"
    }

    init(id: UInt32, kind: String, view: UIView) {
        self.id = id
        self.kind = kind
        self.view = view
    }
}

private struct WireReader {
    let data: Data
    var offset: Int = 0

    mutating func u8() -> UInt8? {
        guard offset + 1 <= data.count else { return nil }
        defer { offset += 1 }
        return data[offset]
    }

    mutating func u16() -> UInt16? {
        guard offset + 2 <= data.count else { return nil }
        defer { offset += 2 }
        return UInt16(data[offset]) | (UInt16(data[offset + 1]) << 8)
    }

    mutating func u32() -> UInt32? {
        guard offset + 4 <= data.count else { return nil }
        defer { offset += 4 }
        let value = data[offset..<(offset + 4)].withUnsafeBytes {
            $0.loadUnaligned(as: UInt32.self)
        }
        return UInt32(littleEndian: value)
    }

    mutating func f32() -> Float? {
        guard let bits = u32() else { return nil }
        return Float(bitPattern: bits)
    }

    mutating func string() -> String? {
        guard let length = u32(), offset + Int(length) <= data.count else { return nil }
        defer { offset += Int(length) }
        return String(decoding: data[offset..<(offset + Int(length))], as: UTF8.self)
    }

    mutating func take(_ count: Int) -> Data? {
        guard offset + count <= data.count else { return nil }
        defer { offset += count }
        return data[offset..<(offset + count)]
    }
}

final class RustHost: NSObject {
    private let container: UIView
    private let context = HostContext()
    private let contextPointer: UnsafeMutableRawPointer
    private var link: RuntimeLink?
    /// The linked app's store and name: what runs, or what a dev build
    /// falls back to when its dev server doesn't answer.
    private var linkedApp: (store: String, app: String)?
    /// Last insets, re-sent when a dev server reconnects.
    private var hostInfoArgs: (CGFloat, CGFloat, CGFloat, Bool)?
    private var disposed = false
    private let metrics = HostMetrics()
    private var lastSize: CGSize = .zero
    private var lastSafeTop: CGFloat = -1
    private var lastSafeBottom: CGFloat = -1
    private var lastKeyboardInset: CGFloat = -1
    private var lastGlass: Bool?
    private var views: [UInt32: UIView] = [:]
    private var tags: [UInt32: NodeTag] = [:]
    private var scrollTags: [ObjectIdentifier: NodeTag] = [:]
    private var scrollScheduled: Set<ObjectIdentifier> = []
    private var viewPool: [String: [UIView]] = [:]
    private var sheetController: UIViewController?
    /// The node shown in the native sheet; drags on the sheet report to it.
    private var sheetNodeId: UInt32?
    /// Height of the native sheet's detent, from the Rust layout.
    private var sheetHeight: CGFloat = 230
    private lazy var nativeApis = NativeApis(
        emit: { [weak self] kind, payload in
            self?.event(id: 0, kind: kind, payload: payload)
        },
        presenter: { [weak self] in
            self?.container.window?.rootViewController
        },
        later: { [weak self] name, work in
            if let self {
                self.metrics.later(name, work)
            } else {
                work()
            }
        }
    )

    var containerSize: CGSize {
        container.bounds.size
    }

    init(container: UIView) {
        self.container = container
        contextPointer = Unmanaged.passRetained(context).toOpaque()
        super.init()

        context.host = self

        let documents = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
        let storePath = documents.appendingPathComponent("cheetah.redb").path
        let arguments = ProcessInfo.processInfo.arguments
        let app: String
        if let index = arguments.firstIndex(of: "--app"), index + 1 < arguments.count {
            // `--app NAME`: the app the linked library opens, by name (UI
            // tests, `cheetah-drive start NAME`).
            app = arguments[index + 1]
        } else {
            // Build-time default (CHEETAH_DEFAULT_APP), e.g. for TestFlight.
            let configured = Bundle.main.object(forInfoDictionaryKey: "CheetahDefaultApp") as? String
            app = configured.flatMap { $0.isEmpty ? nil : $0 } ?? "chat"
        }

        // Dev builds: `--dev-server ws://host:8787`, or the server from the
        // last scanned `cheetah://dev` link, renders the app run by
        // tools/devserver instead of the linked runtime.
        let devServer: String?
        if let index = arguments.firstIndex(of: "--dev-server"), index + 1 < arguments.count {
            devServer = arguments[index + 1]
        } else {
            devServer = DevRuntimeLinks.savedServer
        }
        linkedApp = (storePath, app)
        if let devServer, let dev = DevRuntimeLinks.make(host: self, url: devServer) {
            link = dev
        } else {
            link = makeLinkedRuntime()
        }
    }

    private func makeLinkedRuntime() -> RuntimeLink? {
        guard let linkedApp else { return nil }
        return NativeRuntimeLink(
            storePath: linkedApp.store,
            app: linkedApp.app,
            ops: cheetahOpsCallback,
            measure: cheetahMeasureCallback,
            measureBatch: cheetahMeasureBatchCallback,
            context: contextPointer
        )
    }

    /// A dev build's saved dev server never answered after launch (it isn't
    /// running, or it's on another network): run the app built in instead
    /// of a blank screen. The server is still remembered for next launch.
    /// Main thread.
    func onDevServerUnreachable() {
        guard !disposed, let linked = makeLinkedRuntime() else { return }
        link?.free()
        link = linked
        // A fresh runtime: send it the size and insets, as a reconnect does.
        onRuntimeConnected()
    }

    /// A dev server (re)connected: it runs a fresh app that will send a whole
    /// new view tree, so drop the current one and re-send size and insets.
    /// Main thread.
    func onRuntimeConnected() {
        for id in Array(views.keys) {
            remove(id: id)
        }
        viewPool.removeAll()
        let size = lastSize
        lastSize = .zero
        lastSafeTop = -1
        lastSafeBottom = -1
        lastKeyboardInset = -1
        lastGlass = nil
        if let args = hostInfoArgs {
            updateHostInfo(safeTop: args.0, safeBottom: args.1, keyboardInset: args.2, glass: args.3)
        }
        resize(to: size == .zero ? container.bounds.size : size)
    }

    /// Op frames from the dev server (any thread).
    func receiveDevOps(_ data: Data) {
        onOps(data)
    }

    /// Text measurement for the dev server (any thread).
    func measureForDev(_ requests: [(String, CGFloat, Bool, CGFloat, String?)]) -> [Float] {
        var out: [Float] = []
        out.reserveCapacity(requests.count * 2)
        for (text, size, bold, maxWidth, family) in requests {
            let measured = context.measure(text: text, size: size, bold: bold, family: family, maxWidth: maxWidth)
            out.append(Float(measured.width))
            out.append(Float(measured.height))
        }
        return out
    }

    func updateHostInfo(
        safeTop: CGFloat,
        safeBottom: CGFloat,
        keyboardInset: CGFloat,
        glass: Bool
    ) {
        guard link != nil else {
            return
        }
        hostInfoArgs = (safeTop, safeBottom, keyboardInset, glass)

        let safeTop = max(safeTop, 0)
        let safeBottom = max(safeBottom, 0)
        let keyboardInset = max(keyboardInset, 0)

        if abs(safeTop - lastSafeTop) < 0.5,
           abs(safeBottom - lastSafeBottom) < 0.5,
           abs(keyboardInset - lastKeyboardInset) < 0.5,
           lastGlass == glass
        {
            return
        }
        lastSafeTop = safeTop
        lastSafeBottom = safeBottom
        lastKeyboardInset = keyboardInset
        lastGlass = glass

        let info: [String: Any] = [
            "safeTop": Double(safeTop),
            "safeBottom": Double(safeBottom),
            "keyboardInset": Double(keyboardInset),
            "overlayChrome": true,
            "glass": glass,
            "scale": Double(UIScreen.main.scale),
        ]

        guard
            let data = try? JSONSerialization.data(withJSONObject: info),
            let json = String(data: data, encoding: .utf8)
        else {
            return
        }

        link?.event(id: 0, kind: "host", payload: json)
    }

    func setActive(_ active: Bool) {
        guard link != nil, !disposed else {
            return
        }
        link?.lifecycle(active: active)
    }

    func resize(to size: CGSize) {
        guard link != nil, size.width > 0, size.height > 0 else {
            return
        }
        if abs(size.width - lastSize.width) < 0.5, abs(size.height - lastSize.height) < 0.5 {
            return
        }
        lastSize = size
        link?.resize(width: Float(size.width), height: Float(size.height))
    }

    func dispose() {
        guard !disposed else {
            return
        }
        disposed = true

        link?.free()
        link = nil

        sheetController?.dismiss(animated: false)
        sheetController = nil
        sheetNodeId = nil
        nativeApis.dispose()
        for view in views.values {
            if let native = view as? NativeModuleHostView {
                native.destroy()
            }
        }
        context.host = nil
        Unmanaged<HostContext>.fromOpaque(contextPointer).release()
    }

    deinit {
        dispose()
    }

    fileprivate func onOps(_ data: Data) {
        let received = DispatchTime.now().uptimeNanoseconds
        DispatchQueue.main.async { [weak self] in
            guard let self, !self.disposed else {
                return
            }
            if self.metrics.layoutRoot == nil {
                self.metrics.layoutRoot = { [weak self] in self?.container.window }
            }
            self.metrics.frame(
                bytes: data.count,
                received: received,
                done: { [weak self] report in
                    #if DEBUG
                    print("CheetahPerf apply_us=\(report["apply_us"] ?? 0) op_bytes=\(data.count)")
                    #endif
                    self?.link?.applied(report)
                },
                apply: { self.applyOps(data) }
            )
        }
    }

    private func applyOps(_ data: Data) {
        var reader = WireReader(data: data)
        guard
            let magic = reader.take(4),
            magic == Data("CHT1".utf8),
            let count = reader.u32()
        else {
            return
        }

        for _ in 0..<count {
            guard let tag = reader.u8() else { return }
            metrics.countOp()
            switch tag {
            case 1:
                guard
                    let id = reader.u32(),
                    let kind = reader.string(),
                    let root = reader.u8(),
                    let hasSource = reader.u8()
                else { return }
                var source: String?
                if hasSource != 0 {
                    guard
                        let file = reader.string(),
                        let line = reader.u32(),
                        reader.u32() != nil
                    else { return }
                    source = "\(file):\(line)"
                }
                guard let props = decodeProps(&reader) else { return }
                metrics.measure(.create) {
                    create(id: id, kind: kind, root: root != 0, source: source, props: props)
                }
            case 2:
                guard let id = reader.u32(), let props = decodeProps(&reader) else { return }
                metrics.measure(.props) {
                    update(id: id, props: props)
                }
            case 7:
                guard let id = reader.u32(), let props = decodeProps(&reader) else { return }
                metrics.measure(.props) { updateProps(id: id, delta: props) }
            case 3:
                guard let id = reader.u32(), let count = reader.u32() else { return }
                var children: [UInt32] = []
                for _ in 0..<count {
                    guard let child = reader.u32() else { return }
                    children.append(child)
                }
                metrics.measure(.children) {
                    self.children(id: id, wanted: children)
                }
            case 4:
                guard
                    let id = reader.u32(),
                    let x = reader.f32(),
                    let y = reader.f32(),
                    let width = reader.f32(),
                    let height = reader.f32()
                else { return }
                metrics.measure(.layout) {
                    layout(
                        id: id,
                        target: CGRect(
                            x: CGFloat(x),
                            y: CGFloat(y),
                            width: CGFloat(width),
                            height: CGFloat(height)
                        )
                    )
                }
            case 5:
                guard let id = reader.u32() else { return }
                metrics.measure(.remove) { remove(id: id) }
            case 6:
                guard let id = reader.u32(), let text = reader.string() else { return }
                metrics.measure(.props) { applyText(id: id, text: text) }
            case 8:
                guard
                    let module = reader.string(),
                    let method = reader.string(),
                    let args = reader.string(),
                    let data = args.data(using: .utf8)
                else { return }
                let object = try? JSONSerialization.jsonObject(with: data)
                let payload = object as? [String: Any] ?? [:]
                metrics.measure(.calls, named: "call \(module).\(method)") {
                    _ = nativeApis.invoke(module: module, method: method, args: payload)
                }
            default:
                return
            }
        }
    }

    private func applyText(id: UInt32, text: String) {
        guard let view = views[id] else { return }
        if let label = view as? UILabel {
            label.text = text
        } else if let button = view as? CheetahButton {
            button.title = text
        }
        if var props = tags[id]?.props {
            props.set(.text, .string(text))
            tags[id]?.props = props
        }
    }

    private func decodeProps(_ reader: inout WireReader) -> WireProps? {
        guard let count = reader.u32() else { return nil }
        var props = WireProps()
        props.reserve(Int(min(count, 128)))
        for _ in 0..<count {
            guard let id = reader.u16(), let type = reader.u8() else { return nil }
            let value: PropValue
            switch type {
            case 1:
                guard let string = reader.string() else { return nil }
                value = .string(string)
            case 2:
                guard let number = reader.f32() else { return nil }
                value = .number(number)
            case 3:
                guard let flag = reader.u8() else { return nil }
                value = .bool(flag != 0)
            case 4:
                guard let number = reader.u32() else { return nil }
                value = .count(number)
            default:
                return nil
            }
            // A prop newer than this build: skip it and keep the rest, so new
            // view attributes never break an installed app.
            if let prop = Prop(rawValue: id) {
                props.append(prop, value)
            }
        }
        return props
    }

    private func create(id: UInt32, kind: String, root: Bool, source: String?, props nodeProps: WireProps) {
        let view = obtainView(kind, native: nodeProps.string(.native))
        view.tag = Int(id)

        let node = NodeTag(id: id, kind: kind, view: view)
        node.props = nodeProps
        node.native = nodeProps.string(.native)
        if let source {
            node.source = source
            view.accessibilityHint = source
        }
        if let scroll = view as? UIScrollView, let content = scroll.subviews.first {
            node.container = content
            node.scrollView = scroll
            scrollTags[ObjectIdentifier(scroll)] = node
        } else if let glass = view as? GlassView {
            node.container = glass.contentView
        } else if kind == "column" || kind == "row" || kind == "sheet" || node.isSheet {
            node.container = view
        }

        views[id] = view
        tags[id] = node

        if root {
            container.addSubview(view)
        }

        metrics.measure(.create, named: "props of new \(kind)") {
            applyProps(view, node: node, props: nodeProps)
        }
        if nodeProps.bool(.animate) {
            let target = view.alpha
            view.alpha = 0
            UIView.animate(
                withDuration: 0.22,
                delay: 0,
                options: [.curveEaseOut, .allowUserInteraction]
            ) {
                view.alpha = target
            }
        }
    }

    private func makeView(_ kind: String) -> UIView {
        switch kind {
        case "text":
            let label = InsetLabel()
            label.numberOfLines = 0
            label.textColor = .white
            return label

        case "button":
            let button = CheetahButton()
            button.addTarget(self, action: #selector(buttonTapped(_:)), for: .touchUpInside)
            return button

        case "input":
            let field = InsetTextField()
            field.borderStyle = .none
            field.textColor = .white
            field.autocapitalizationType = .sentences
            field.returnKeyType = .send
            field.addTarget(self, action: #selector(textChanged(_:)), for: .editingChanged)
            field.delegate = self
            return field

        case "list", "scroll":
            let scroll = UIScrollView()
            scroll.showsVerticalScrollIndicator = true
            scroll.alwaysBounceVertical = true
            scroll.keyboardDismissMode = .interactive
            scroll.delegate = self
            scroll.clipsToBounds = true
            scroll.contentInsetAdjustmentBehavior = .never
            let content = UIView()
            scroll.addSubview(content)
            return scroll

        case "hscroll":
            let scroll = UIScrollView()
            scroll.showsHorizontalScrollIndicator = false
            scroll.showsVerticalScrollIndicator = false
            scroll.alwaysBounceHorizontal = true
            scroll.delegate = self
            scroll.clipsToBounds = true
            scroll.contentInsetAdjustmentBehavior = .never
            let content = UIView()
            scroll.addSubview(content)
            return scroll

        case "image":
            let imageView = UIImageView()
            imageView.contentMode = .scaleAspectFill
            imageView.clipsToBounds = true
            imageView.isUserInteractionEnabled = false
            return imageView

        case "native":
            return NativeModuleHostView()

        case "glass":
            return GlassView()

        case "map":
            let initialFrame = container.bounds.width > 0 && container.bounds.height > 0
                ? container.bounds
                : CGRect(x: 0, y: 0, width: 1, height: 1)
            let map = MKMapView(frame: initialFrame)
            map.backgroundColor = UIColor(hex: "#101826")
            map.isOpaque = true
            map.showsCompass = false
            map.showsScale = false
            map.isRotateEnabled = false
            map.isPitchEnabled = false
            map.delegate = self
            return map

        default:
            let view = UIView()
            view.clipsToBounds = true
            return view
        }
    }

    private func update(id: UInt32, props: WireProps) {
        guard let view = views[id], let node = tags[id] else {
            return
        }
        node.props = props
        applyProps(view, node: node, props: props)
    }

    private func updateProps(id: UInt32, delta: WireProps) {
        guard let view = views[id], let node = tags[id] else {
            return
        }
        var props = node.props ?? WireProps()
        props.merge(delta)
        node.props = props
        applyProps(view, node: node, props: props)
    }

    private func children(id: UInt32, wanted: [UInt32]) {
        // A native element's children go to its module (e.g. map pins).
        if let node = tags[id], node.container == nil, let native = views[id] as? NativeModuleHostView {
            metrics.measure(.map) {
                native.setChildren(wanted.compactMap { childId in
                    views[childId].map { (view: $0, props: tags[childId]?.props?.dictionary ?? [:]) }
                })
            }
            return
        }

        // Leaf views such as MKMapView, UITextField and UIButton own internal
        // subviews. Only nodes that opted into a container may be pruned.
        guard let node = tags[id], let parent = node.container else {
            return
        }
        let wantedViews = Set(wanted.compactMap { views[$0] })

        for subview in parent.subviews where !wantedViews.contains(subview) {
            subview.removeFromSuperview()
        }

        // Only what isn't already in its place: inserting a view again makes
        // UIKit lay it out and draw it again.
        var placed = parent.subviews
        var index = 0
        for childId in wanted {
            guard let child = views[childId] else {
                continue
            }
            if let childNode = tags[childId], childNode.isSheet {
                if childNode.kind == "sheet" {
                    presentSheetIfNeeded(child, id: childId)
                }
                continue
            }
            // A page goes straight to the screen it presents: put here
            // first, its whole subtree would join this window, then move
            // to the page's a turn later.
            if let host = child as? NativeModuleHostView, host.presents {
                continue
            }
            if index >= placed.count || placed[index] !== child {
                if let old = placed.firstIndex(where: { $0 === child }) {
                    placed.remove(at: old)
                }
                let target = min(index, placed.count)
                // Named by where it goes: into a view on screen, UIKit
                // tells the whole subtree it's in a window.
                metrics.measure(.insert, named: parent.window != nil ? "insert on screen" : "insert off screen") {
                    parent.insertSubview(child, at: target)
                }
                placed.insert(child, at: target)
            }
            index += 1
        }

        if node.scrollView != nil {
            updateScrollContent(node)
        }
    }

    private func layout(id: UInt32, target: CGRect) {
        guard let view = views[id] else {
            return
        }
        if tags[id]?.isSheet == true {
            // The native sheet's height follows the Rust layout.
            updateSheetHeight(target.height)
            return
        }

        // A map pin: the map positions it; only its size comes from layout.
        if let pin = view.superview as? ViewAnnotationView {
            pin.fit(target.size)
            return
        }

        let current = placement(of: view)
        if let node = tags[id], node.animate, view.superview != nil,
           current.width > 0, current.height > 0, current != target
        {
            animate(node) {
                self.place(view, target)
            }
        } else {
            place(view, target)
        }

        if let node = tags[id], node.scrollView != nil {
            updateScrollContent(node)
            applyScroll(node)
        }

        if let map = view as? MKMapView, let node = tags[id] {
            metrics.measure(.map) {
                map.setNeedsLayout()
                map.layoutIfNeeded()
                if let props = node.mapProps {
                    applyMap(map, props: props)
                }
            }
        }
    }

    /// Set a laid-out frame through bounds and center: unlike `frame`, they
    /// stay valid while a transform (scale, rotate) is applied.
    private func place(_ view: UIView, _ rect: CGRect) {
        view.bounds.size = rect.size
        view.center = CGPoint(x: rect.midX, y: rect.midY)
        updateShadowPath(view)
    }

    /// A shadow's outline, given: without it Core Animation draws the view
    /// off screen to find it, each time the view changes. Only for views with
    /// a background, whose outline is their rounded rectangle.
    private func updateShadowPath(_ view: UIView) {
        let layer = view.layer
        guard layer.shadowOpacity > 0, view.backgroundColor != nil else {
            layer.shadowPath = nil
            return
        }
        layer.shadowPath = UIBezierPath(
            roundedRect: view.bounds, cornerRadius: layer.cornerRadius
        ).cgPath
    }

    private func placement(of view: UIView) -> CGRect {
        let size = view.bounds.size
        return CGRect(
            x: view.center.x - size.width / 2,
            y: view.center.y - size.height / 2,
            width: size.width,
            height: size.height
        )
    }

    /// Run `changes` with the node's timing: ease-out, or a spring.
    private func animate(_ node: NodeTag, _ changes: @escaping () -> Void) {
        let duration = max(node.transitionMs, 0) / 1000
        if node.spring {
            UIView.animate(
                withDuration: duration,
                delay: 0,
                usingSpringWithDamping: 0.75,
                initialSpringVelocity: 0,
                options: [.allowUserInteraction, .beginFromCurrentState],
                animations: changes
            )
        } else {
            UIView.animate(
                withDuration: duration,
                delay: 0,
                options: [.curveEaseOut, .allowUserInteraction, .beginFromCurrentState],
                animations: changes
            )
        }
    }

    /// Opacity and transform (`translate_x`, `translate_y`, `scale`,
    /// `rotate`). With `animate`, changes ease (or spring) over
    /// `transition_ms`.
    private func applyMotion(_ view: UIView, node: NodeTag, props: WireProps) {
        // A finger has it, or it's springing to rest: Rust's position
        // waits, and is where it comes to rest by then.
        if node.drag?.moving == true {
            return
        }
        let alpha = props.has(.opacity) ? CGFloat((props.number(.opacity) ?? 0)) : 1.0
        let scale = props.has(.scale) ? (props.number(.scale) ?? 0) : 1.0
        let radians = (props.number(.rotate) ?? 0) * .pi / 180
        let transform = CGAffineTransform(
            translationX: (props.number(.translateX) ?? 0),
            y: (props.number(.translateY) ?? 0)
        )
        .rotated(by: radians)
        .scaledBy(x: scale, y: scale)
        guard view.alpha != alpha || view.transform != transform else {
            return
        }
        if node.animate, view.window != nil {
            animate(node) {
                view.alpha = alpha
                view.transform = transform
            }
        } else {
            view.alpha = alpha
            view.transform = transform
        }
    }

    private func updateSheetHeight(_ height: CGFloat) {
        guard height > 0, abs(height - sheetHeight) > 0.5 else {
            return
        }
        sheetHeight = height
        guard let sheet = sheetController?.sheetPresentationController else {
            return
        }
        sheet.animateChanges {
            sheet.invalidateDetents()
        }
    }

    /// The native sheet's look, from the sheet element's `native_props`:
    ///   background: color behind the content (default: clear on iOS 26, so
    ///     the system's Liquid Glass shows; "#171717" before)
    ///   grabber: system grabber (default true)
    ///   cornerRadius: (default 28)
    private func styleSheet(_ controller: UIViewController, props: WireProps) {
        var config: [String: Any] = [:]
        if let raw = props.string(.nativeProps),
           let data = raw.data(using: .utf8),
           let parsed = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
        {
            config = parsed
        }
        if let background = config["background"] as? String {
            controller.view.backgroundColor = UIColor(hex: background)
        } else if #available(iOS 26.0, *) {
            controller.view.backgroundColor = .clear
        } else {
            controller.view.backgroundColor = UIColor(hex: "#171717")
        }
        if let sheet = controller.sheetPresentationController {
            sheet.prefersGrabberVisible = (config["grabber"] as? Bool) ?? true
            sheet.preferredCornerRadius = CGFloat((config["cornerRadius"] as? NSNumber)?.doubleValue ?? 28)
        }
    }

    private func presentSheetIfNeeded(_ view: UIView, id: UInt32) {
        guard sheetController == nil else {
            return
        }
        guard let presenter = container.window?.rootViewController else {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.05) { [weak self, weak view] in
                guard let self, let view else {
                    return
                }
                self.presentSheetIfNeeded(view, id: id)
            }
            return
        }

        let controller = UIViewController()
        controller.isModalInPresentation = true
        view.translatesAutoresizingMaskIntoConstraints = false
        controller.view.addSubview(view)
        NSLayoutConstraint.activate([
            view.leadingAnchor.constraint(equalTo: controller.view.leadingAnchor),
            view.trailingAnchor.constraint(equalTo: controller.view.trailingAnchor),
            view.topAnchor.constraint(equalTo: controller.view.topAnchor),
            view.bottomAnchor.constraint(equalTo: controller.view.bottomAnchor),
        ])

        controller.modalPresentationStyle = .pageSheet
        if let sheet = controller.sheetPresentationController {
            let identifier = UISheetPresentationController.Detent.Identifier("cheetah-search")
            let detent = UISheetPresentationController.Detent.custom(identifier: identifier) { [weak self] context in
                min(self?.sheetHeight ?? 230, context.maximumDetentValue)
            }
            sheet.detents = [detent]
            sheet.selectedDetentIdentifier = identifier
            sheet.largestUndimmedDetentIdentifier = identifier
            sheet.prefersScrollingExpandsWhenScrolledToEdge = false
        }
        styleSheet(controller, props: tags[id]?.props ?? WireProps())

        // The sheet can't be dismissed, so a drag down only "attempts" it:
        // see presentationControllerDidAttemptToDismiss.
        controller.presentationController?.delegate = self
        presenter.present(controller, animated: false)
        sheetController = controller
        sheetNodeId = id
    }

    private func remove(id: UInt32) {
        if tags[id]?.isSheet == true {
            sheetController?.dismiss(animated: false)
            sheetController = nil
            sheetNodeId = nil
        }
        guard let view = views.removeValue(forKey: id) else {
            return
        }
        if let scroll = view as? UIScrollView {
            scrollTags.removeValue(forKey: ObjectIdentifier(scroll))
        }
        var native: String?
        if let host = view as? NativeModuleHostView {
            if let name = host.moduleName, NativeModuleHostView.reusable.contains(name) {
                host.recycle()
                native = name
            } else {
                host.destroy()
            }
        }
        view.removeFromSuperview()
        if let kind = tags[id]?.kind {
            recycleView(view, kind: kind, native: native)
        }
        tags.removeValue(forKey: id)
    }

    /// Named in the frame report: what making each kind of view costs, new
    /// or from the pool.
    private func obtainView(_ kind: String, native: String? = nil) -> UIView {
        guard let key = poolKey(kind, native: native), var pool = viewPool[key], let view = pool.popLast() else {
            return metrics.measure(.create, named: "new \(kind)") { makeView(kind) }
        }
        viewPool[key] = pool
        metrics.measure(.create, named: "reused \(kind)") { resetView(view, kind: kind) }
        return view
    }

    private func recycleView(_ view: UIView, kind: String, native: String? = nil) {
        guard let key = poolKey(kind, native: native), viewPool[key, default: []].count < 64 else {
            return
        }
        viewPool[key, default: []].append(view)
    }

    /// A native element's host is pooled by its module, and only for modules
    /// that are kept (NativeModuleHostView.reusable).
    private func poolKey(_ kind: String, native: String? = nil) -> String? {
        switch kind {
        case "text", "button", "column", "row", "space", "image", "glass":
            return kind
        case "native":
            guard let native, NativeModuleHostView.reusable.contains(native) else { return nil }
            return "native \(native)"
        default:
            return nil
        }
    }

    private func resetView(_ view: UIView, kind: String) {
        view.tag = 0
        view.alpha = 1
        view.transform = .identity
        view.layer.borderWidth = 0
        view.layer.shadowOpacity = 0
        view.backgroundColor = nil
        view.layer.cornerRadius = 0
        view.clipsToBounds = false
        // Taps and gestures were the last element's: a reused view would
        // send them for the new one (taps go by tag).
        view.gestureRecognizers?.forEach { view.removeGestureRecognizer($0) }
        view.isUserInteractionEnabled = !(view is UILabel || view is UIImageView)
        view.setNeedsLayout()
        switch kind {
        case "text":
            if let label = view as? UILabel {
                label.text = nil
                label.attributedText = nil
                label.numberOfLines = 0
                label.textAlignment = .natural
                label.textColor = .white
            }
        case "button":
            if let button = view as? CheetahButton {
                button.title = nil
                button.insets = .zero
                button.titleFont = .systemFont(ofSize: 14)
                button.titleColor = .white
                button.titleAlignment = .center
            }
        case "column", "row":
            view.subviews.forEach { $0.removeFromSuperview() }
        case "glass":
            if let glass = view as? GlassView {
                glass.contentView.subviews.forEach { $0.removeFromSuperview() }
                glass.prepareForReuse()
            }
        case "image":
            if let image = view as? UIImageView {
                image.image = nil
                image.contentMode = .scaleAspectFill
            }
        default:
            break
        }
    }

    private func applyProps(_ view: UIView, node: NodeTag, props: WireProps) {
        let text = props.string(.text)
        let size = max((props.number(.size) ?? 14), 1)
        let bold = props.bool(.bold)
        let fontFamily = props.string(.font)
        let font = uiFont(size: size, bold: bold, family: fontFamily)

        if let label = view as? UILabel {
            // All of a node's props come again when one changes (its frame,
            // its opacity): set only what differs, or each label is laid
            // out and drawn again in the commit.
            let lineHeight = props.number(.lineHeight)
            if let text, lineHeight == nil, label.text != text || Self.hasLineHeight(label) {
                label.text = text
            }
            if label.font != font {
                label.font = font
            }
            if let color = props.string(.color) {
                let color = UIColor(hex: color)
                if label.textColor != color {
                    label.textColor = color
                }
            }
            if let align = props.string(.align) {
                let alignment = textAlignment(align)
                if label.textAlignment != alignment {
                    label.textAlignment = alignment
                }
            }
            if let lines = props.number(.lines) {
                let count = Int(lines)
                let mode: NSLineBreakMode = count == 1 ? .byTruncatingTail : .byWordWrapping
                if label.numberOfLines != count {
                    label.numberOfLines = count
                }
                if label.lineBreakMode != mode {
                    label.lineBreakMode = mode
                }
            }
            if let lineHeight, let text {
                let paragraph = NSMutableParagraphStyle()
                paragraph.minimumLineHeight = lineHeight
                paragraph.maximumLineHeight = lineHeight
                paragraph.alignment = label.textAlignment
                paragraph.lineBreakMode = label.lineBreakMode
                let attributed = NSAttributedString(
                    string: text,
                    attributes: [
                        .font: font,
                        .foregroundColor: label.textColor ?? .white,
                        .paragraphStyle: paragraph,
                    ]
                )
                if label.attributedText != attributed {
                    label.attributedText = attributed
                }
            }
        }

        if let button = view as? CheetahButton {
            if let text {
                button.title = text
            }
            button.titleFont = font
            if let color = props.string(.color) {
                button.titleColor = UIColor(hex: color)
            }
            if let align = props.string(.align) {
                button.titleAlignment = textAlignment(align)
            }
        }

        if let field = view as? UITextField {
            field.font = font
            if let color = props.string(.color) {
                field.textColor = UIColor(hex: color)
            }
            if let placeholder = props.string(.placeholder) {
                field.attributedPlaceholder = NSAttributedString(
                    string: placeholder,
                    attributes: [
                        .foregroundColor: UIColor(
                            hex: props.string(.placeholderColor) ?? "#a3a3a3"
                        ),
                    ]
                )
            }
            if let align = props.string(.align) {
                field.textAlignment = textAlignment(align)
            }
            if let value = props.string(.value) {
                let previous = node.lastValue
                node.lastValue = value
                if field.isFirstResponder {
                    // Do not echo a stale Rust value back into the field while
                    // the user is typing ahead of the actor. An explicit clear
                    // after send is the one update we must apply immediately.
                    if let previous, !previous.isEmpty, value.isEmpty {
                        node.updating = true
                        field.text = value
                        node.updating = false
                    }
                } else if field.text != value {
                    node.updating = true
                    field.text = value
                    node.updating = false
                }
            }
        }

        if props.bool(.pressable), node.tapRecognizer == nil {
            view.isUserInteractionEnabled = true
            let tap = UITapGestureRecognizer(target: self, action: #selector(viewTapped(_:)))
            view.addGestureRecognizer(tap)
            node.tapRecognizer = tap
        }

        // Pull-to-refresh (`refresh` / `refreshing`) on vertical scrolls.
        if let scroll = view as? UIScrollView, node.kind != "hscroll" {
            if props.bool(.refresh) {
                let control = scroll.refreshControl ?? {
                    let created = UIRefreshControl()
                    created.addTarget(self, action: #selector(refreshPulled(_:)), for: .valueChanged)
                    scroll.refreshControl = created
                    return created
                }()
                if props.bool(.refreshing), !control.isRefreshing {
                    control.beginRefreshing()
                } else if !props.bool(.refreshing), control.isRefreshing {
                    control.endRefreshing()
                }
            } else if scroll.refreshControl != nil {
                scroll.refreshControl = nil
            }
        }

        let gestureKinds = Set(
            (props.string(.gestures) ?? "")
                .split(separator: ",")
                .map { $0.trimmingCharacters(in: .whitespaces) }
                .filter { !$0.isEmpty }
        )
        if !gestureKinds.isEmpty || node.gestures != nil {
            let relay = node.gestures ?? GestureRelay(view: view) { [weak self, weak node] payload in
                guard let self, let node else { return }
                self.event(id: node.id, kind: "gesture", payload: payload)
            }
            node.gestures = relay
            relay.update(kinds: gestureKinds, tap: node.tapRecognizer)
        }

        if props.string(.drag) == "x" {
            let relay = node.drag ?? DragRelay(view: view) { [weak self, weak node] kind, payload in
                guard let self, let node else { return }
                self.event(id: node.id, kind: kind, payload: payload)
            }
            node.drag = relay
            relay.update(
                snaps: props.string(.dragSnaps) ?? "0",
                edge: props.has(.dragEdge) ? props.number(.dragEdge) : nil
            )
        } else if let relay = node.drag {
            relay.remove()
            node.drag = nil
        }

        if let imageView = view as? UIImageView, let source = props.string(.src) {
            if node.imageSource != source {
                node.imageSource = source
                imageView.image = nil
                loadImage(source, into: imageView, node: node)
            }
        }

        if let imageView = view as? UIImageView, let fit = props.string(.fit) {
            imageView.contentMode = fit == "contain" ? .scaleAspectFit : .scaleAspectFill
        }

        if let native = view as? NativeModuleHostView {
            native.onEvent = { [weak self] kind, payload in
                self?.event(id: node.id, kind: kind, payload: payload)
            }
            metrics.measure(.modules, named: "module \(props.string(.native) ?? "")") {
                native.configure(
                    name: props.string(.native) ?? "",
                    props: props.dictionary
                )
            }
        }

        if let pin = view.superview as? ViewAnnotationView {
            pin.move(to: props.dictionary)
        }
        if node.isSheet, node.id == sheetNodeId, let controller = sheetController {
            styleSheet(controller, props: props)
        }

        if let background = props.string(.bg) {
            view.backgroundColor = UIColor(hex: background)
        } else if ["text", "row", "column", "space"].contains(node.kind) {
            // A removed `bg` must not leave the old color behind.
            view.backgroundColor = node.kind == "text" ? .clear : nil
        }

        if let glass = view as? GlassView {
            metrics.measure(.glass) {
                glass.apply(
                    style: props.string(.glassStyle) ?? "regular",
                    tint: props.string(.glassTint),
                    interactive: props.bool(.glassInteractive),
                    fallback: props.string(.bg)
                )
            }
        }

        if let map = view as? MKMapView {
            node.mapProps = props.dictionary
            // A map created during the create pass has no superview yet. Let
            // the first layout pass install it in the window before MapKit
            // initializes its Metal-backed map layer.
            if map.superview != nil {
                metrics.measure(.map) { applyMap(map, props: props.dictionary) }
            }
        }

        node.animate = props.bool(.animate)
        let radius = (props.number(.radius) ?? 0)
        view.layer.cornerRadius = radius
        view.layer.cornerCurve = .continuous
        if let scroll = view as? UIScrollView {
            // Rows include overscan outside the viewport, so scroll views clip
            // even without a corner radius, unless the view says `clip=false`
            // (a carousel whose neighbouring pages peek in).
            scroll.clipsToBounds = props.flag(.clip) ?? true
        } else if let glass = view as? GlassView {
            glass.updateShape(radius: radius)
        } else {
            view.clipsToBounds = props.bool(.clip) || radius > 0
        }

        let borderWidth = (props.number(.borderWidth) ?? 0)
        if borderWidth > 0 {
            view.layer.borderWidth = borderWidth
            view.layer.borderColor = UIColor(
                hex: props.string(.borderColor) ?? "#ffffff"
            ).cgColor
        } else {
            view.layer.borderWidth = 0
        }
        node.transitionMs = props.has(.transitionMs) ? (props.number(.transitionMs) ?? 0) : 200
        node.spring = props.bool(.spring)
        applyMotion(view, node: node, props: props)
        if props.bool(.shadow) {
            view.layer.shadowColor = UIColor.black.cgColor
            view.layer.shadowOpacity = 0.3
            view.layer.shadowRadius = 8
            view.layer.shadowOffset = CGSize(width: 0, height: 4)
            updateShadowPath(view)
            view.layer.masksToBounds = false
        } else {
            view.layer.shadowOpacity = 0
        }

        let base = (props.number(.pad) ?? 0)
        let horizontal = (props.number(.padH) ?? base)
        let vertical = (props.number(.padV) ?? base)
        let insets = UIEdgeInsets(top: vertical, left: horizontal, bottom: vertical, right: horizontal)
        if let label = view as? InsetLabel {
            label.insets = insets
        }
        if let field = view as? InsetTextField {
            field.insets = insets
        }
        if let button = view as? CheetahButton {
            button.insets = insets
        }

        if let label = props.string(.label) {
            view.accessibilityLabel = label
            view.isAccessibilityElement = true
            view.accessibilityTraits = .button
        }

        if let testID = props.string(.testId) {
            view.accessibilityIdentifier = testID
        }

        if let scroll = view as? UIScrollView {
            if props.has(.contentInsetTop) || props.has(.contentInsetBottom) {
                let top = props.has(.contentInsetTop)
                    ? (props.number(.contentInsetTop) ?? 0)
                    : scroll.contentInset.top
                let bottom = props.has(.contentInsetBottom)
                    ? (props.number(.contentInsetBottom) ?? 0)
                    : scroll.contentInset.bottom
                scroll.contentInset = UIEdgeInsets(
                    top: top,
                    left: 0,
                    bottom: bottom,
                    right: 0
                )
            }
            if let contentHeight = props.number(.contentHeight) {
                node.contentHeight = contentHeight
                updateScrollContent(node)
            }
            if let contentWidth = props.number(.contentWidth) {
                node.contentWidth = contentWidth
                updateScrollContent(node)
            }
            if let scrollTo = props.number(.scrollTo) {
                node.pendingScrollTo = scrollTo
                applyScroll(node)
            }
            if let paged = props.flag(.paged) {
                node.paged = paged
                scroll.isPagingEnabled = paged
            }
            node.pageScale = props.has(.pageScale) ? (props.number(.pageScale) ?? 0) : 1
            if let scrollX = props.number(.scrollX) {
                let target = scrollX
                let animated = node.paged && abs(scroll.contentOffset.x - target) > 1
                scroll.setContentOffset(
                    CGPoint(x: target, y: scroll.contentOffset.y),
                    animated: animated
                )
                DispatchQueue.main.async { [weak self, weak scroll] in
                    guard let self, let scroll else { return }
                    self.updateCarouselScale(scroll, node)
                }
            }
        }
    }

    private var fonts: [String: UIFont] = [:]

    private func uiFont(size: CGFloat, bold: Bool, family: String?) -> UIFont {
        let key = "\(family ?? "")|\(size)|\(bold)"
        if let known = fonts[key] {
            return known
        }
        let font = Self.font(size: size, bold: bold, family: family)
        fonts[key] = font
        return font
    }

    /// Whether a label still has a line height that its props no longer ask
    /// for: plain text clears it.
    private static func hasLineHeight(_ label: UILabel) -> Bool {
        guard let attributed = label.attributedText, attributed.length > 0,
              let paragraph = attributed.attribute(.paragraphStyle, at: 0, effectiveRange: nil) as? NSParagraphStyle
        else {
            return false
        }
        return paragraph.minimumLineHeight > 0 || paragraph.maximumLineHeight > 0
    }

    /// The font a text is drawn (and measured) in: `family` is a view's
    /// `font=`, nil for the system font.
    static func font(size: CGFloat, bold: Bool, family: String?) -> UIFont {
        let name: String?
        switch family {
        case "satoshi": name = "Satoshi-Regular"
        case "satoshi-medium": name = "Satoshi-Medium"
        case "satoshi-bold": name = "Satoshi-Bold"
        case "brice": name = "Brice-SemiBold"
        case "brice-semibold": name = "Brice-SemiBold"
        case "brice-bold": name = "Brice-Bold"
        case "general": name = "GeneralSans-Regular"
        case "general-medium": name = "GeneralSans-Medium"
        case "general-semibold": name = "GeneralSans-Semibold"
        case "general-bold": name = "GeneralSans-Bold"
        default: name = nil
        }
        if let name, let font = UIFont(name: name, size: size) {
            return font
        }
        return UIFont.systemFont(ofSize: size, weight: bold ? .bold : .regular)
    }

    private func applyMap(_ map: MKMapView, props: [String: Any]) {
        if let dark = props["mapDark"] as? NSNumber {
            map.overrideUserInterfaceStyle = dark.boolValue ? .dark : .light
        }

        if let latitude = props["mapLatitude"] as? NSNumber,
           let longitude = props["mapLongitude"] as? NSNumber,
           let latitudeDelta = props["mapLatitudeDelta"] as? NSNumber,
           let longitudeDelta = props["mapLongitudeDelta"] as? NSNumber
        {
            let region = MKCoordinateRegion(
                center: CLLocationCoordinate2D(
                    latitude: latitude.doubleValue,
                    longitude: longitude.doubleValue
                ),
                span: MKCoordinateSpan(
                    latitudeDelta: latitudeDelta.doubleValue,
                    longitudeDelta: longitudeDelta.doubleValue
                )
            )
            map.setRegion(region, animated: false)
            // MapKit may discard an early region update while the view is
            // still zero-sized. Re-apply once the first layout pass is done.
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) { [weak map] in
                map?.setRegion(region, animated: false)
            }
        }

        guard
            let rawMarkers = props["mapMarkers"] as? String,
            let data = rawMarkers.data(using: .utf8),
            let markers = try? JSONSerialization.jsonObject(with: data) as? [[String: Any]]
        else {
            return
        }

        let oldAnnotations = map.annotations.filter { $0 is MKPointAnnotation }
        map.removeAnnotations(oldAnnotations)

        for marker in markers {
            guard
                let latitude = marker["lat"] as? NSNumber,
                let longitude = marker["lng"] as? NSNumber
            else {
                continue
            }
            let annotation = MKPointAnnotation()
            annotation.coordinate = CLLocationCoordinate2D(
                latitude: latitude.doubleValue,
                longitude: longitude.doubleValue
            )
            annotation.title = marker["name"] as? String
            map.addAnnotation(annotation)
        }
    }

    private func updateScrollContent(_ node: NodeTag) {
        guard let scroll = node.scrollView, let content = node.container else {
            return
        }

        if node.kind == "hscroll" {
            let width = max(node.contentWidth, scroll.bounds.width, 1)
            let height = max(scroll.bounds.height, 1)
            content.frame = CGRect(x: 0, y: 0, width: width, height: height)
            scroll.contentSize = CGSize(width: width, height: height)
            return
        }

        let width = max(scroll.bounds.width, 1)
        let height = max(node.contentHeight, 1)
        content.frame = CGRect(x: 0, y: 0, width: width, height: height)
        scroll.contentSize = CGSize(width: width, height: height)
    }

    private func loadImage(_ source: String, into imageView: UIImageView, node: NodeTag) {
        if source.hasPrefix("asset://") {
            let name = String(source.dropFirst("asset://".count))
            imageView.image = UIImage(named: name)
            return
        }

        guard let url = URL(string: source) else {
            return
        }

        if let cached = cheetahImageCache.object(forKey: url as NSURL) {
            imageView.image = cached
            return
        }

        URLSession.shared.dataTask(with: url) { [weak self, weak imageView] data, _, _ in
            guard let data, let image = UIImage(data: data) else {
                return
            }
            cheetahImageCache.setObject(image, forKey: url as NSURL)
            DispatchQueue.main.async {
                guard
                    let self,
                    let imageView,
                    self.tags[UInt32(imageView.tag)]?.imageSource == source
                else {
                    return
                }
                imageView.image = image
                node.imageSource = source
            }
        }.resume()
    }

    private func applyScroll(_ node: NodeTag) {
        guard let scroll = node.scrollView, let target = node.pendingScrollTo, scroll.bounds.height > 0 else {
            return
        }

        let contentOffset = target - scroll.contentInset.top
        node.lastScrollTo = target
        scroll.setContentOffset(CGPoint(x: 0, y: contentOffset), animated: false)
        if abs(scroll.contentOffset.y - contentOffset) <= 1 {
            node.pendingScrollTo = nil
        }
    }

    private func updateCarouselScale(_ scroll: UIScrollView, _ node: NodeTag) {
        guard node.paged, scroll.bounds.width > 0, let content = node.container else {
            return
        }
        let pageWidth = scroll.bounds.width
        let viewportCenter = scroll.contentOffset.x + pageWidth / 2
        for (index, page) in content.subviews.enumerated() {
            guard let card = page.subviews.first else { continue }
            let pageCenter = CGFloat(index) * pageWidth + pageWidth / 2
            let distance = min(abs(viewportCenter - pageCenter) / pageWidth, 1)
            let scale = 1 - (1 - node.pageScale) * distance
            card.transform = CGAffineTransform(scaleX: scale, y: scale)
        }
    }

    @objc private func buttonTapped(_ sender: CheetahButton) {
        event(id: UInt32(sender.tag), kind: "click", payload: "")
    }

    @objc private func refreshPulled(_ control: UIRefreshControl) {
        guard let scroll = control.superview as? UIScrollView,
              let node = scrollTags[ObjectIdentifier(scroll)]
        else {
            return
        }
        event(id: node.id, kind: "refresh", payload: "")
    }

    @objc private func viewTapped(_ sender: UITapGestureRecognizer) {
        guard let view = sender.view else {
            return
        }
        container.endEditing(true)
        event(id: UInt32(view.tag), kind: "click", payload: "")
    }

    @objc private func textChanged(_ sender: UITextField) {
        let id = UInt32(sender.tag)
        guard let node = tags[id], !node.updating else {
            return
        }
        event(id: id, kind: "change", payload: sender.text ?? "")
    }

    private func event(id: UInt32, kind: String, payload: String) {
        guard link != nil else {
            return
        }
        link?.eventCode(id: id, code: eventCode(kind), payload: payload)
    }

    private func eventCode(_ kind: String) -> UInt32 {
        switch kind {
        case "click": return 1
        case "change": return 2
        case "submit": return 3
        case "scroll": return 4
        case "page": return 5
        case "focus": return 6
        case "blur": return 7
        case "marker": return 8
        case "host": return 9
        case "incoming": return 10
        case "ack": return 11
        case "fail": return 12
        case "flush": return 13
        case "gesture": return 17
        case "refresh": return 18
        case "load": return 19
        case "dismiss": return 20
        case "drag": return 21
        case "snap": return 22
        case "connection": return 14
        case "select": return 15
        case "native": return 16
        default: return 0
        }
    }

    private func textAlignment(_ align: String) -> NSTextAlignment {
        switch align {
        case "center":
            return .center
        case "end":
            return .right
        default:
            return .left
        }
    }

    private func contentAlignment(_ align: String) -> UIControl.ContentHorizontalAlignment {
        switch align {
        case "center":
            return .center
        case "end":
            return .right
        default:
            return .left
        }
    }
}

extension RustHost: UIAdaptivePresentationControllerDelegate {
    /// A drag down on the sheet: the app decides what it means, e.g.
    /// shrinking an expanded sheet back to its resting height.
    func presentationControllerDidAttemptToDismiss(_ presentationController: UIPresentationController) {
        guard let id = sheetNodeId else {
            return
        }
        event(id: id, kind: "dismiss", payload: "")
    }
}

extension RustHost: UIScrollViewDelegate {
    func scrollViewDidEndDecelerating(_ scrollView: UIScrollView) {
        emitHorizontalPage(scrollView)
    }

    func scrollViewDidEndScrollingAnimation(_ scrollView: UIScrollView) {
        emitHorizontalPage(scrollView)
    }

    private func emitHorizontalPage(_ scrollView: UIScrollView) {
        let key = ObjectIdentifier(scrollView)
        guard let node = scrollTags[key], node.kind == "hscroll", scrollView.bounds.width > 0 else {
            return
        }
        let page = Int(round(scrollView.contentOffset.x / scrollView.bounds.width))
        guard page != node.lastPage else {
            return
        }
        node.lastPage = page
        event(id: node.id, kind: "page", payload: String(page))
    }

    func scrollViewDidScroll(_ scrollView: UIScrollView) {
        let key = ObjectIdentifier(scrollView)
        guard let node = scrollTags[key] else {
            return
        }
        if node.kind == "hscroll" {
            updateCarouselScale(scrollView, node)
            return
        }
        guard node.pendingScrollTo == nil else {
            return
        }

        let offset = scrollView.contentOffset.y + scrollView.contentInset.top
        if let last = node.lastScrollTo, abs(offset - last) < 1 {
            return
        }
        if scrollScheduled.contains(key) {
            return
        }

        scrollScheduled.insert(key)
        DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(16)) { [weak self, weak scrollView] in
            guard let self, let scrollView else {
                return
            }
            self.scrollScheduled.remove(key)
            guard let node = self.scrollTags[key], node.pendingScrollTo == nil else {
                return
            }
            self.event(
                id: node.id,
                kind: "scroll",
                payload: String(Double(scrollView.contentOffset.y + scrollView.contentInset.top))
            )
        }
    }
}

extension RustHost: MKMapViewDelegate {
    func mapView(_ mapView: MKMapView, viewFor annotation: MKAnnotation) -> MKAnnotationView? {
        guard annotation is MKPointAnnotation else {
            return nil
        }

        let identifier = "cheetah-place"
        let marker = mapView.dequeueReusableAnnotationView(withIdentifier: identifier)
            as? MKMarkerAnnotationView
            ?? MKMarkerAnnotationView(annotation: annotation, reuseIdentifier: identifier)
        marker.annotation = annotation
        marker.markerTintColor = UIColor(hex: "#e5522f")
        marker.glyphImage = UIImage(systemName: "fork.knife")
        marker.canShowCallout = true
        marker.displayPriority = .required
        return marker
    }
}

extension RustHost: UITextFieldDelegate {
    func textFieldDidBeginEditing(_ textField: UITextField) {
        let id = UInt32(textField.tag)
        guard tags[id] != nil else {
            return
        }
        event(id: id, kind: "focus", payload: "")
    }

    func textFieldDidEndEditing(_ textField: UITextField) {
        let id = UInt32(textField.tag)
        guard tags[id] != nil else {
            return
        }
        event(id: id, kind: "blur", payload: "")
    }

    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        let id = UInt32(textField.tag)
        guard tags[id] != nil else {
            return true
        }
        event(id: id, kind: "submit", payload: "")
        return true
    }
}
