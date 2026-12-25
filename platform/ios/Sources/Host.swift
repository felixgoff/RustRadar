// Puts the shared SwiftUI interface (platform/apple) over the map on iPhone and iPad. The map is
// winit's view under it: a touch between the panels goes through to the map untouched.

import Combine
import SwiftUI
import UIKit

@_cdecl("rustradar_native_attach")
func rustradarNativeAttach(_ view: UnsafeMutableRawPointer?, _ send: @escaping Send) -> Bool {
    // before iOS 16 the interface Rust draws stays
    guard #available(iOS 16.0, *), let view else { return false }
    let map = Unmanaged<UIView>.fromOpaque(view).takeUnretainedValue()
    Model.shared.sendToRust = send
    MainActor.assumeIsolated { Host.shared.start(over: map) }
    return true
}

/// How many times its white the screen shows now, for the map's highlights (crates/app/src/native.rs).
@_silgen_name("rustradar_native_headroom")
private func rustradarNativeHeadroom(_ headroom: Float)

@_cdecl("rustradar_native_update")
func rustradarNativeUpdate(_ json: UnsafePointer<CChar>) {
    guard #available(iOS 16.0, *) else { return }
    Model.shared.take(json)
    MainActor.assumeIsolated {
        Host.shared.arrange()
        // HDR on the iPhone alone, not the iPad
        if UIDevice.current.userInterfaceIdiom == .phone { rustradarNativeHeadroom(Float(UIScreen.main.currentEDRHeadroom)) }
    }
}

@available(iOS 16.0, *)
@MainActor
final class Host {
    static let shared = Host()

    private weak var map: UIView?
    private var watching: [AnyCancellable] = []

    func start(over map: UIView) {
        self.map = map
        for name in [UIResponder.keyboardWillChangeFrameNotification, UIResponder.keyboardWillHideNotification] {
            NotificationCenter.default.publisher(for: name).sink { note in
                let frame = note.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? CGRect ?? .zero
                let hidden = note.name == UIResponder.keyboardWillHideNotification
                withAnimation(.easeOut(duration: 0.25)) { Model.shared.keyboard = hidden ? 0 : max(0, UIScreen.main.bounds.height - frame.minY) }
            }.store(in: &watching)
        }
        arrange()
    }

    /// Puts the interface in the window once there is one.
    func arrange() {
        guard let map, let window = map.window, !window.isHidden, let root = window.rootViewController, root.view.window != nil else { return }
        guard !root.children.contains(where: { $0 is UIHostingController<ThemeView> }) else { return }
        let host = UIHostingController(rootView: ThemeView(model: Model.shared))
        let shield = Shield(frame: root.view.bounds)
        shield.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        root.addChild(host)
        host.view.backgroundColor = .clear
        host.view.frame = shield.bounds
        host.view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        shield.addSubview(host.view)
        root.view.addSubview(shield)
        host.didMove(toParent: root)
        window.overrideUserInterfaceStyle = .dark
    }
}

/// Takes the touches on the panels, and lets the map have the others.
@available(iOS 16.0, *)
private final class Shield: UIView {
    override func point(inside point: CGPoint, with event: UIEvent?) -> Bool { Model.shared.covers(convert(point, to: nil)) }
}

/// The map blurred, under a panel's colour.
@available(iOS 16.0, *)
struct Backdrop: UIViewRepresentable {
    func makeUIView(context: Context) -> UIVisualEffectView { UIVisualEffectView(effect: UIBlurEffect(style: .systemUltraThinMaterialDark)) }
    func updateUIView(_ view: UIVisualEffectView, context: Context) {}
}
