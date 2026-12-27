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
    var error: String?
    var page: Page?
    var notices: [Notice]
    var speeds: Speeds?
    /// How many filters are on.
    var filters: Int
    var credits: String
    /// The theme's colours, and its panels as they stand now.
    var look: Look
    var layout: Arrangement
    /// A phone on its side: how wide the column with the panels is.
    var column: CGFloat?
    /// How much of the right side is the developers' panel's, under this interface.
    var dev: CGFloat
    var folded: Bool
    var mapOnly: Bool
    var browsing: Bool
    var details: Bool
    /// The few filters a theme may have in sight.
    var quick: [Setting]
    var modeTitle: String
}

/// What opens over the interface: the filters, the API keys or the keyboard shortcuts.
struct Page: Decodable {
    var id: String
    var title: String
    var subtitle: String?
    var groups: [SettingGroup]
    var status: Badge?
    var primary: Setting?
    var secondary: Setting?
}

/// What must be said whatever is on show: an update, a map that stopped.
struct Notice: Decodable, Identifiable {
    var id: String
    var tone: String
    var title: String
    var text: String
    var button: Setting
    var copy: String?
    var copyTitle: String
    var close: String?
}

/// The colours of the map's speed limits.
struct Speeds: Decodable {
    var unit: String
    var bands: [Band]

    struct Band: Decodable {
        var text: String
        var color: String
    }
}

struct ModeItem: Decodable, Identifiable {
    var id: String
    var title: String
    var shown: Bool
}

struct SearchDoc: Decodable {
    var query: String
    var placeholder: String
    var placeholderAll: String
    var searching: Bool
    var results: [SearchResult]
    /// Grows each time the search should take the keyboard.
    var focus: Int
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
    var showAll: String?
    var sort: Setting?
    var rows: [ListRow]
    /// The values count who is watching.
    var watched: Bool
    var columns: [String]
}

struct ListRow: Decodable, Identifiable {
    var id: String
    var title: String
    var subtitle: String
    var value: String
    var badge: Badge?
    var selected: Bool
    var letters: String
    /// The table's columns between the title and the value.
    var cells: [String]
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
    var photoLink: String?
    var photoAt: Int?
    var photos: Int?
    var logo: String?
    var tab: String?
    var tabs: [Setting.Option]?
    var chart: AltitudeChart?
    var canShow: Bool?
    var origin: RouteEnd?
    var destination: RouteEnd?
    var progress: Progress?
    var link: Link?
    var sections: [DetailSection]
    var board: Board?
    var short: String?
    var registration: String?
    var letters: String?
    /// How long to go.
    var left: String?
    var numbers: [Number]?
    /// More to say beside the numbers, in rows.
    var facts: [Number]?
    var timeline: [Step]?
    var earlier: [Earlier]?

    struct Progress: Decodable {
        var value: Double
        var text: String
    }
}

struct Number: Decodable {
    var title: String
    var text: String
    var value: String
    var unit: String
    /// How far round its dial it is, or the way its needle points.
    var share: Double
    var turn: Double?
}

struct Step: Decodable {
    var title: String
    var value: String
    var note: String?
    var tone: String?
    var rest: String
    /// `done`, `now` or `ahead`.
    var state: String
}

struct Earlier: Decodable {
    var title: String
    var note: String
    var value: String
    var tone: String?
}

struct Link: Decodable {
    var title: String
    var url: String
}

/// The altitude over the flight's track.
struct AltitudeChart: Decodable {
    var empty: String?
    var points: [Point]
    var rows: [[String]]
    var columns: [String]
    var top: Double
    var xTicks: [Tick]
    var yTicks: [Tick]
    var zone: String
    var summary: String
    var export: Export?

    struct Point: Decodable, Identifiable {
        var t: Double
        var altitude: Double
        var text: String
        var id: Double { t }
    }

    struct Tick: Decodable {
        var at: Double
        var text: String
    }

    struct Export: Decodable {
        var title: String
        var hint: String
        var enabled: Bool
        var note: String
        var formats: [Format]

        struct Format: Decodable, Identifiable {
            var id: String
            var title: String
            var hint: String
        }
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
    var note: String?
}

struct DetailRow: Decodable {
    var label: String
    var value: String
    var note: String?
    var tone: String?
    var dim: Bool?
    /// A row that is a button: the command it sends, with `id`.
    var then: String?
    var id: String?
    var url: String?
    /// The line on the map that the row explains.
    var swatch: Swatch?

    struct Swatch: Decodable {
        var colors: [String]
        var dashed: Bool
    }

    enum CodingKeys: String, CodingKey {
        case label, value, note, tone, dim, id, url, swatch
        case then = "do"
    }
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
    var note: String?
    var link: Link?
    var badge: Badge?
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
    var low: Double?
    var high: Double?
    var step: Double?
    var enabled: Bool?
    var placeholder: String?
    var secure: Bool?
    /// Grows when the app itself changed a text: only then does the field take `value`.
    var revision: Int?
    var picked: [Option]?
    var keys: String?

    struct Option: Decodable, Identifiable {
        var id: String
        var title: String
        var on: Bool?
        var count: String?
        var color: String?
    }
}

/// What the map shows beside the pointer.
struct Hover: Decodable {
    var x: Double
    var y: Double
    var title: String
    var lines: [Badge]
    var photo: String?
    var credit: String?
    var logo: String?
    var progress: Double?
}

private struct HoverMessage: Decodable {
    var hover: Hover?
}

private struct AtMessage: Decodable {
    var at: [CGFloat]?
}

/// Apart from the model: it changes with every move of the pointer or the map.
@available(iOS 16.0, macOS 13.0, *)
final class Pointer: ObservableObject {
    static let shared = Pointer()
    @Published var hover: Hover?
    /// Where what is picked is on the map; nothing while it is out of sight.
    @Published var at: CGPoint?
}

@available(iOS 16.0, macOS 13.0, *)
final class Model: ObservableObject {
    static let shared = Model()

    @Published var document: Document?
    /// The button the settings were opened from.
    @Published var settingsAt: String?
    /// Where the buttons for the settings are, and what the settings grow out of (the Mac's).
    var settingsButtons: [String: CGRect] = [:]
    var settingsFrom = CGRect.zero
    /// How much of a phone's screen the keyboard takes.
    @Published var keyboard: CGFloat = 0
    /// Which parts of the window the panels cover, and the only part that shows the map, if there is one.
    var covered: [String: CGRect] = [:]
    var hole: CGRect?
    var sendToRust: Send?

    func take(_ json: UnsafePointer<CChar>) {
        do {
            let data = Data(bytes: json, count: strlen(json))
            if data.starts(with: Data(#"{"hover""#.utf8)) {
                #if DEBUG
                if posing { return }
                #endif
                Pointer.shared.hover = try JSONDecoder().decode(HoverMessage.self, from: data).hover
                return
            }
            if data.starts(with: Data(#"{"at""#.utf8)) {
                Pointer.shared.at = try JSONDecoder().decode(AtMessage.self, from: data).at.map { CGPoint(x: $0[0], y: $0[1]) }
                return
            }
            document = try JSONDecoder().decode(Document.self, from: data)
        } catch {
            NSLog("RustRadar: the native interface cannot read its document: \(error)")
        }
        #if DEBUG
        rehearse()
        #endif
    }

    /// Whether the interface is at `point`, and not the map.
    func covers(_ point: CGPoint) -> Bool {
        covered.values.contains { $0.contains(point) } || hole.map { !$0.contains(point) } ?? false
    }

    /// Opens the settings out of the button `id`, or out of the few buttons it is among.
    func openSettings(_ id: String) {
        let button = settingsButtons[id] ?? .zero
        let group = covered.values.filter { $0.contains(button) && $0.width <= 360 && $0.height <= 360 }.min { $0.width * $0.height < $1.width * $1.height }
        settingsFrom = group ?? button
        settingsAt = id
    }

    /// Closes the page and, on a phone, the settings under it.
    func closeSheet() {
        #if os(iOS)
        settingsAt = nil
        #endif
        if let page = document?.page { send("closePage", page.id) }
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
    /// Opens what RUSTRADAR_SHOW names, for the pictures CI takes: a mode ("ships"), its first
    /// row's details ("ships-detail"), those in full ("aircraft-whole") or one of their tabs ("aircraft-route"), the settings, a
    /// page ("ships-filters"), or what lies over the map ("aircraft-over").
    private var show = ProcessInfo.processInfo.environment["RUSTRADAR_SHOW"]?.split(separator: "-").map(String.init) ?? []
    private var posing = false
    private var picked = false

    private func rehearse() {
        guard let document, let mode = show.first else { return }
        if document.mode != mode { return send("mode", mode) }
        let what = show.count > 1 ? show[1] : ""
        switch what {
        case "": show = []
        case "settings":
            show = []
            openSettings("map")
        case "filters", "keys", "help":
            show = []
            send(what)
        case "over":
            show = []
            posing = true
            send("set", "railMap", ["on": true])
            send("set", "railShows", ["value": "speeds"])
            for _ in 0..<7 { send("zoom", nil, ["value": 1]) }
            Pointer.shared.hover = Hover(x: 620, y: 300, title: "SAS1423", lines: [Badge(text: "A20N · SE-ROH", tone: ""), Badge(text: "ARN → CPH", tone: ""), Badge(text: "Signal at danger", tone: "warn")], progress: 0.4)
        default:
            if !picked, let first = document.list.rows.first {
                picked = true
                send("pick", first.id)
            } else if picked, document.detail != nil {
                show = []
                if what == "whole" { send("details", nil, ["on": true]) } else if what != "detail" { send("tab", what) }
            }
        }
    }
    #endif
}
