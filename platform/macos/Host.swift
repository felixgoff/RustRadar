// Puts the shared SwiftUI interface (platform/apple) over the map in the Mac app's window: a card
// along the left, the map's buttons and the credits at the right. Built and linked by
// crates/app/build.rs.

import AppKit
import SwiftUI

@_cdecl("rustradar_native_attach")
func rustradarNativeAttach(_ view: UnsafeMutableRawPointer?, _ send: @escaping Send) -> Bool {
    // before macOS 13 the interface Rust draws stays
    guard #available(macOS 13.0, *), let view else { return false }
    let map = Unmanaged<NSView>.fromOpaque(view).takeUnretainedValue()
    Model.shared.sendToRust = send
    MainActor.assumeIsolated { Host.shared.start(over: map) }
    return true
}

@_cdecl("rustradar_native_update")
func rustradarNativeUpdate(_ json: UnsafePointer<CChar>) {
    guard #available(macOS 13.0, *) else { return }
    Model.shared.take(json)
}

@_cdecl("rustradar_native_active")
@MainActor
func rustradarNativeActive() -> Bool {
    NSApp.isActive
}

@available(macOS 13.0, *)
@MainActor
final class Host {
    static let shared = Host()

    func start(over map: NSView) {
        let panel = Shield(NSHostingView(rootView: PanelView(model: Model.shared).background(Backdrop())), sized: false)
        panel.layer?.cornerRadius = 12
        panel.layer?.masksToBounds = true
        let controls = Shield(NSHostingView(rootView: ControlsView(model: Model.shared)), sized: true)
        let credits = NSHostingView(rootView: CreditsView(model: Model.shared))
        credits.sizingOptions = .intrinsicContentSize
        let over = Unclickable(rootView: OverMapView(model: Model.shared))
        over.sizingOptions = []
        for piece in [over, panel, controls, credits] {
            piece.translatesAutoresizingMaskIntoConstraints = false
            piece.wantsLayer = true
            map.addSubview(piece)
            // over the map's own layer, which is not a view's
            piece.layer?.zPosition = 1
        }
        NSLayoutConstraint.activate([
            over.leadingAnchor.constraint(equalTo: map.leadingAnchor),
            over.trailingAnchor.constraint(equalTo: map.trailingAnchor),
            over.topAnchor.constraint(equalTo: map.topAnchor),
            over.bottomAnchor.constraint(equalTo: map.bottomAnchor),
            panel.leadingAnchor.constraint(equalTo: map.leadingAnchor, constant: 12),
            panel.topAnchor.constraint(equalTo: map.topAnchor, constant: 12),
            panel.bottomAnchor.constraint(equalTo: map.bottomAnchor, constant: -12),
            panel.widthAnchor.constraint(equalToConstant: 340),
            controls.trailingAnchor.constraint(equalTo: map.trailingAnchor, constant: -16),
            controls.bottomAnchor.constraint(equalTo: map.bottomAnchor, constant: -32),
            credits.trailingAnchor.constraint(equalTo: map.trailingAnchor, constant: -16),
            credits.bottomAnchor.constraint(equalTo: map.bottomAnchor, constant: -8),
            credits.leadingAnchor.constraint(greaterThanOrEqualTo: panel.trailingAnchor, constant: 12),
        ])
    }
}

/// What lies over the map without being in the mouse's way.
@available(macOS 13.0, *)
private final class Unclickable<Content: View>: NSHostingView<Content> {
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
}

/// The system's translucent sidebar, blended with the map behind it.
@available(macOS 13.0, *)
private struct Backdrop: NSViewRepresentable {
    func makeNSView(context: Context) -> NSVisualEffectView {
        let view = NSVisualEffectView()
        view.material = .sidebar
        view.blendingMode = .withinWindow
        view.state = .active
        return view
    }

    func updateNSView(_ view: NSVisualEffectView, context: Context) {}
}

/// Holds a piece of the interface and keeps the mouse there from the map: AppKit passes an event no
/// control takes on to the view under it, which is the map's.
@available(macOS 13.0, *)
private final class Shield: NSView {
    init<Content: View>(_ content: NSHostingView<Content>, sized: Bool) {
        super.init(frame: .zero)
        wantsLayer = true
        // the panel takes the height it is given; its content must not size the window
        content.sizingOptions = sized ? .intrinsicContentSize : []
        content.translatesAutoresizingMaskIntoConstraints = false
        addSubview(content)
        NSLayoutConstraint.activate([
            content.leadingAnchor.constraint(equalTo: leadingAnchor),
            content.trailingAnchor.constraint(equalTo: trailingAnchor),
            content.topAnchor.constraint(equalTo: topAnchor),
            content.bottomAnchor.constraint(equalTo: bottomAnchor),
        ])
        addTrackingArea(NSTrackingArea(rect: .zero, options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect], owner: self))
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { nil }

    override func mouseEntered(with event: NSEvent) { Model.shared.send("covered", nil, ["on": true]) }
    override func mouseExited(with event: NSEvent) { Model.shared.send("covered", nil, ["on": false]) }
    override func mouseDown(with event: NSEvent) {}
    override func mouseUp(with event: NSEvent) {}
    override func mouseDragged(with event: NSEvent) {}
    override func rightMouseDown(with event: NSEvent) {}
    override func rightMouseUp(with event: NSEvent) {}
    override func rightMouseDragged(with event: NSEvent) {}
    override func otherMouseDown(with event: NSEvent) {}
    override func otherMouseUp(with event: NSEvent) {}
    override func scrollWheel(with event: NSEvent) {}
    override func magnify(with event: NSEvent) {}
    override func rotate(with event: NSEvent) {}
}
