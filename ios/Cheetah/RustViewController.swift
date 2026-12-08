import UIKit

final class RustViewController: UIViewController {
    private var host: RustHost?
    private var keyboardObserver: NSObjectProtocol?
    private var focusObserver: NSObjectProtocol?
    /// Space kept between a revealed field and the keyboard.
    private let keyboardMargin: CGFloat = 16
    private var lifecycleObservers: [NSObjectProtocol] = []

    override var preferredStatusBarStyle: UIStatusBarStyle {
        .lightContent
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        overrideUserInterfaceStyle = .dark
        view.backgroundColor = UIColor(hex: "#313338")

        let container = UIView()
        container.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(container)

        NSLayoutConstraint.activate([
            container.topAnchor.constraint(equalTo: view.topAnchor),
            container.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            container.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            container.bottomAnchor.constraint(equalTo: view.bottomAnchor),
        ])

        host = RustHost(container: container)

        keyboardObserver = NotificationCenter.default.addObserver(
            forName: UIResponder.keyboardWillChangeFrameNotification,
            object: nil,
            queue: .main
        ) { [weak self] notification in
            guard let self else {
                return
            }
            self.view.layoutIfNeeded()
            self.updateHost()
            if let end = notification.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect {
                let keyboard = self.view.convert(end, from: nil)
                self.revealFocusedField(keyboardTop: keyboard.minY)
            }
        }
        // Moving to another field while the keyboard is already up.
        focusObserver = NotificationCenter.default.addObserver(
            forName: UITextField.textDidBeginEditingNotification,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            guard let self else {
                return
            }
            let keyboard = self.view.keyboardLayoutGuide.layoutFrame
            if keyboard.height > 0 {
                self.revealFocusedField(keyboardTop: keyboard.minY)
            }
        }

        // A tap outside any text field puts the keyboard away. It doesn't
        // swallow the tap: buttons and rows under it still get it.
        let dismiss = UITapGestureRecognizer(target: self, action: #selector(dismissKeyboard))
        dismiss.cancelsTouchesInView = false
        dismiss.delegate = self
        view.addGestureRecognizer(dismiss)

        lifecycleObservers = [
            NotificationCenter.default.addObserver(
                forName: UIApplication.didEnterBackgroundNotification,
                object: nil,
                queue: .main
            ) { [weak self] _ in
                self?.host?.setActive(false)
            },
            NotificationCenter.default.addObserver(
                forName: UIApplication.willEnterForegroundNotification,
                object: nil,
                queue: .main
            ) { [weak self] _ in
                guard let self else {
                    return
                }
                self.view.layoutIfNeeded()
                self.updateHost()
                self.host?.setActive(true)
            },
        ]
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        updateHost()
    }

    private func updateHost() {
        guard let host else {
            return
        }

        let keyboardFrame = view.keyboardLayoutGuide.layoutFrame
        let keyboardInset: CGFloat
        if keyboardFrame.minY > 0, keyboardFrame.minY < view.bounds.maxY {
            keyboardInset = max(0, view.bounds.maxY - keyboardFrame.minY)
        } else {
            keyboardInset = 0
        }

        let glass: Bool
        #if compiler(>=6.2)
        if #available(iOS 26.0, *) {
            glass = true
        } else {
            glass = false
        }
        #else
        glass = false
        #endif

        host.updateHostInfo(
            safeTop: view.safeAreaInsets.top,
            safeBottom: view.safeAreaInsets.bottom,
            keyboardInset: keyboardInset,
            glass: glass
        )

        let size = host.containerSize
        if size.width > 0, size.height > 0 {
            host.resize(to: size)
        }
    }

    @objc private func dismissKeyboard() {
        view.endEditing(true)
    }

    /// Scroll the field being edited up out from under the keyboard, as
    /// UIKit apps do: only when the keyboard covers it, by just enough, in
    /// the nearest vertical scroll view holding it. A field that floats above
    /// the keyboard on its own is left alone.
    private func revealFocusedField(keyboardTop: CGFloat) {
        guard keyboardTop < view.bounds.maxY,
              let field = Self.firstResponder(in: view)
        else {
            return
        }
        var ancestor = field.superview
        while let current = ancestor {
            if let scroll = current as? UIScrollView, scroll.alwaysBounceVertical {
                break
            }
            ancestor = current.superview
        }
        guard let scroll = ancestor as? UIScrollView else {
            return
        }
        let bottom = field.convert(field.bounds, to: view).maxY
        let covered = bottom + keyboardMargin - keyboardTop
        if covered > 0 {
            let offset = CGPoint(x: scroll.contentOffset.x, y: scroll.contentOffset.y + covered)
            scroll.setContentOffset(offset, animated: true)
        }
    }

    private static func firstResponder(in view: UIView) -> UIView? {
        if view.isFirstResponder {
            return view
        }
        for subview in view.subviews {
            if let found = firstResponder(in: subview) {
                return found
            }
        }
        return nil
    }

    deinit {
        if let keyboardObserver {
            NotificationCenter.default.removeObserver(keyboardObserver)
        }
        if let focusObserver {
            NotificationCenter.default.removeObserver(focusObserver)
        }
        for observer in lifecycleObservers {
            NotificationCenter.default.removeObserver(observer)
        }
        host?.dispose()
    }
}

extension RustViewController: UIGestureRecognizerDelegate {
    /// Taps on a text field keep the keyboard, and so do taps on controls
    /// (a composer's Send keeps it up to type the next message).
    func gestureRecognizer(_ gestureRecognizer: UIGestureRecognizer, shouldReceive touch: UITouch) -> Bool {
        var view = touch.view
        while let current = view {
            if current is UIControl || current is UITextView {
                return false
            }
            view = current.superview
        }
        return true
    }

    /// Alongside every other recognizer, so it never takes a tap from them.
    func gestureRecognizer(
        _ gestureRecognizer: UIGestureRecognizer,
        shouldRecognizeSimultaneouslyWith otherGestureRecognizer: UIGestureRecognizer
    ) -> Bool {
        true
    }
}
