// Puts the shared SwiftUI interface (platform/apple) over the map on iPhone and iPad: a bottom
// sheet the map stays live behind, or a card at the side where the screen is wide or low. The map
// is winit's view; nothing here covers it whole, so its touches reach it untouched.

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

@_cdecl("rustradar_native_update")
func rustradarNativeUpdate(_ json: UnsafePointer<CChar>) {
    guard #available(iOS 16.0, *) else { return }
    Model.shared.take(json)
    MainActor.assumeIsolated { Host.shared.arrange() }
}

@available(iOS 16.0, *)
@MainActor
final class Host {
    static let shared = Host()

    private weak var map: UIView?
    private var sheet: UIHostingController<PanelView>?
    private var card: UIViewController?
    private var overlays: [UIViewController] = []
    private var shownDetail: String?

    private static let peek = UISheetPresentationController.Detent.Identifier("peek")
    /// Lower than the system's medium: what the map follows stands in the middle of the screen.
    private static let half = UISheetPresentationController.Detent.Identifier("half")

    func start(over map: UIView) {
        self.map = map
        arrange()
    }

    /// Brings what is on screen in line with the window's shape and the document.
    func arrange() {
        guard let map, let window = map.window, !window.isHidden, let root = window.rootViewController, root.view.window != nil else { return }
        let traits = window.traitCollection
        let beside = traits.horizontalSizeClass == .regular || traits.verticalSizeClass == .compact
        if overlays.isEmpty { addOverlays(to: root) }
        if !beside, let old = card {
            remove(old)
            card = nil
        }
        if beside, let old = sheet {
            sheet = nil
            old.dismiss(animated: true)
        }
        if beside, card == nil { card = addCard(to: root) }
        if !beside, sheet == nil, root.presentedViewController == nil { sheet = present(on: root) }

        // something picked on the map: its details come up
        let detail = Model.shared.document?.detail.map { $0.kind + $0.id }
        if detail != shownDetail {
            shownDetail = detail
            if detail != nil, let controller = sheet?.sheetPresentationController, controller.selectedDetentIdentifier == Self.peek {
                controller.animateChanges { controller.selectedDetentIdentifier = Self.half }
            }
        }
    }

    private func present(on root: UIViewController) -> UIHostingController<PanelView> {
        let host = UIHostingController(rootView: PanelView(model: Model.shared))
        host.isModalInPresentation = true
        if let controller = host.sheetPresentationController {
            controller.detents = [.custom(identifier: Self.peek) { _ in 128 }, .custom(identifier: Self.half) { $0.maximumDetentValue * 0.42 }, .large()]
            controller.selectedDetentIdentifier = Self.half
            controller.largestUndimmedDetentIdentifier = Self.half
            controller.prefersGrabberVisible = true
        }
        root.present(host, animated: true)
        return host
    }

    private func addCard(to root: UIViewController) -> UIViewController {
        let host = UIHostingController(rootView: PanelView(model: Model.shared).background(.regularMaterial).clipShape(RoundedRectangle(cornerRadius: 16)))
        let safe = add(host, to: root)
        NSLayoutConstraint.activate([
            host.view.leadingAnchor.constraint(equalTo: safe.leadingAnchor, constant: 12),
            host.view.topAnchor.constraint(equalTo: safe.topAnchor, constant: 12),
            host.view.bottomAnchor.constraint(equalTo: safe.bottomAnchor, constant: -12),
            host.view.widthAnchor.constraint(equalToConstant: 340),
        ] + overlays.map { $0.view.leadingAnchor.constraint(greaterThanOrEqualTo: host.view.trailingAnchor, constant: 12) })
        return host
    }

    private func addOverlays(to root: UIViewController) {
        let over = UIHostingController(rootView: OverMapView(model: Model.shared))
        _ = add(over, to: root)
        over.view.isUserInteractionEnabled = false
        NSLayoutConstraint.activate([
            over.view.leadingAnchor.constraint(equalTo: root.view.leadingAnchor),
            over.view.trailingAnchor.constraint(equalTo: root.view.trailingAnchor),
            over.view.topAnchor.constraint(equalTo: root.view.topAnchor),
            over.view.bottomAnchor.constraint(equalTo: root.view.bottomAnchor),
        ])
        let controls = UIHostingController(rootView: ControlsView(model: Model.shared))
        controls.sizingOptions = .intrinsicContentSize
        var safe = add(controls, to: root)
        NSLayoutConstraint.activate([
            controls.view.trailingAnchor.constraint(equalTo: safe.trailingAnchor, constant: -10),
            controls.view.topAnchor.constraint(equalTo: safe.topAnchor, constant: 10),
        ])
        let credits = UIHostingController(rootView: CreditsView(model: Model.shared))
        credits.sizingOptions = .intrinsicContentSize
        safe = add(credits, to: root)
        credits.view.isUserInteractionEnabled = false
        NSLayoutConstraint.activate([
            credits.view.trailingAnchor.constraint(equalTo: controls.view.leadingAnchor, constant: -10),
            credits.view.topAnchor.constraint(equalTo: safe.topAnchor, constant: 4),
            credits.view.leadingAnchor.constraint(greaterThanOrEqualTo: safe.leadingAnchor, constant: 12),
        ])
        overlays = [controls, credits]
    }

    private func add(_ child: UIViewController, to root: UIViewController) -> UILayoutGuide {
        root.addChild(child)
        child.view.backgroundColor = .clear
        child.view.translatesAutoresizingMaskIntoConstraints = false
        root.view.addSubview(child.view)
        child.didMove(toParent: root)
        return root.view.safeAreaLayoutGuide
    }

    private func remove(_ child: UIViewController) {
        child.willMove(toParent: nil)
        child.view.removeFromSuperview()
        child.removeFromParent()
    }
}
