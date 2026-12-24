// What the Rust side hands over (crates/app/src/native.rs, `Model::document`) and the way back.
// Shared by the iPhone and the Mac app.

import Foundation
import SwiftUI

typealias Send = @convention(c) (UnsafePointer<CChar>?) -> Void

struct Document: Decodable {
    var mode: String
    var modes: [ModeItem]
    var search: SearchDoc
    var list: ListDoc
    var detail: Detail?
    var settings: [SettingGroup]
    var tilted: Bool
    var bearing: Double
    var dialog: Bool
    var error: String?
    var credits: String
}

struct ModeItem: Decodable, Identifiable {
    var id: String
    var title: String
    var shown: Bool
}

struct SearchDoc: Decodable {
    var query: String
    var placeholder: String
    var searching: Bool
    var results: [SearchResult]
}

struct SearchResult: Decodable, Identifiable {
    var id: String
    var icon: String
    var title: String
    var subtitle: String
    var group: String
}

struct ListDoc: Decodable {
    var title: String
    var total: Int
    var phase: String
    var message: String
    var canRetry: Bool?
    var sort: Setting?
    var rows: [ListRow]
}

struct ListRow: Decodable, Identifiable {
    var id: String
    var title: String
    var subtitle: String
    var value: String
    var badge: Badge?
    var selected: Bool
}

struct Badge: Decodable {
    var text: String
    var tone: String
}

struct Detail: Decodable {
    var kind: String
    var id: String
    var title: String
    var subtitle: String
    var badges: [Badge]
    var following: Bool?
    var loading: Bool?
    var canReload: Bool?
    var reloading: Bool?
    var note: String?
    var back: String?
    var photo: String?
    var photoCredit: String?
    var origin: RouteEnd?
    var destination: RouteEnd?
    var progress: Progress?
    var link: Link?
    var sections: [DetailSection]
    var board: Board?

    struct Progress: Decodable {
        var value: Double
        var text: String
    }

    struct Link: Decodable {
        var title: String
        var url: String
    }
}

struct RouteEnd: Decodable {
    var code: String
    var city: String
    var label: String
    var time: String
    var note: String?
    var tone: String?
}

struct DetailSection: Decodable {
    var title: String
    var rows: [DetailRow]
}

struct DetailRow: Decodable {
    var label: String
    var value: String
    var note: String?
    var tone: String?
    var dim: Bool?
}

struct Board: Decodable {
    var mode: String
    var phase: String
    var rows: [BoardRow]
    var more: Bool
    var busy: Bool
    var note: String
}

struct BoardRow: Decodable {
    var id: String
    var day: String?
    var enabled: Bool
    var time: String
    var title: String
    var subtitle: String
    var note: String
    var status: String?
    var tone: String?
}

struct SettingGroup: Decodable {
    var title: String
    var items: [Setting]
}

struct Setting: Decodable, Identifiable {
    var kind: String
    var id: String
    var title: String
    var hint: String
    var on: Bool?
    var value: String?
    var options: [Option]?
    var number: Double?
    var min: Double?
    var max: Double?

    struct Option: Decodable, Identifiable {
        var id: String
        var title: String
    }
}

@available(iOS 16.0, macOS 13.0, *)
final class Model: ObservableObject {
    static let shared = Model()

    @Published var document: Document?
    @Published var settingsOpen = false
    var sendToRust: Send?

    func take(_ json: UnsafePointer<CChar>) {
        do {
            document = try JSONDecoder().decode(Document.self, from: Data(bytes: json, count: strlen(json)))
        } catch {
            NSLog("RustRadar: the native interface cannot read its document: \(error)")
        }
        #if DEBUG
        rehearse()
        #endif
    }

    /// Sends a command (`Model::action` in native.rs).
    func send(_ what: String, _ id: String? = nil, _ more: [String: Any] = [:]) {
        var command = more
        command["do"] = what
        command["id"] = id
        guard let data = try? JSONSerialization.data(withJSONObject: command), let text = String(data: data, encoding: .utf8) else { return }
        text.withCString { sendToRust?($0) }
    }

    #if DEBUG
    /// Opens what RUSTRADAR_SHOW names, for the pictures CI takes: a mode ("trains"), its first
    /// row's details ("trains-detail") or the settings ("aircraft-settings").
    private var show = ProcessInfo.processInfo.environment["RUSTRADAR_SHOW"]?.split(separator: "-").map(String.init) ?? []

    private func rehearse() {
        guard let document, let mode = show.first else { return }
        if document.mode != mode {
            send("mode", mode)
        } else if show.count == 1 {
            show = []
        } else if show[1] == "settings" {
            show = []
            settingsOpen = true
        } else if let first = document.list.rows.first {
            show = []
            send("pick", first.id)
        }
    }
    #endif
}
