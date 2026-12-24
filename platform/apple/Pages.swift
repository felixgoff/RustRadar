// The pages (filters, API keys, keyboard shortcuts), the notices, the altitude chart, and what lies
// over the map. Shared by the iPhone and the Mac app.

import Charts
import SwiftUI

/// The sheet over the panel: the open page, or a phone's settings.
@available(iOS 16.0, macOS 13.0, *)
struct SheetView: View {
    @ObservedObject var model: Model
    /// What is still in sight while the sheet leaves.
    @State private var last: Page?

    var body: some View {
        let page = model.document?.page ?? (model.settingsOpen ? nil : last)
        Group {
            #if os(iOS)
            NavigationStack {
                Group {
                    if let page { PageForm(model: model, page: page) } else { SettingsView(model: model) }
                }
                .navigationTitle(page?.title ?? "Map")
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) { Button("Done") { model.closeSheet() } }
                    if let reset = page?.secondary {
                        ToolbarItem(placement: .cancellationAction) { PressButton(model: model, item: reset) }
                    }
                }
            }
            .presentationDetents([.medium, .large])
            #else
            if let page { PageView(model: model, page: page).frame(width: 440, height: 560) }
            #endif
        }
        .onAppear { last = model.document?.page }
        .onChange(of: model.document?.page?.id) { id in
            if id != nil { last = model.document?.page }
        }
    }
}

/// A page with a head of its own, where no navigation bar gives it one.
@available(iOS 16.0, macOS 13.0, *)
struct PageView: View {
    let model: Model
    let page: Page

    var body: some View {
        VStack(spacing: 0) {
            HStack(alignment: .firstTextBaseline) {
                Text(page.title).font(.title2.bold())
                Spacer()
                if let reset = page.secondary { PressButton(model: model, item: reset) }
                Button("Done") { model.closeSheet() }.keyboardShortcut(.cancelAction)
            }
            .padding(.horizontal)
            .padding(.top, 18)
            PageForm(model: model, page: page).scrollContentBackground(.hidden)
        }
    }
}

@available(iOS 16.0, macOS 13.0, *)
struct PageForm: View {
    let model: Model
    let page: Page

    var body: some View {
        Form {
            if let subtitle = page.subtitle { Section { Text(subtitle).foregroundStyle(.secondary).monospacedDigit() } }
            ForEach(Array(page.groups.enumerated()), id: \.offset) { entry in
                let group = entry.element
                Section {
                    ForEach(group.items) { ItemView(model: model, item: $0) }
                } header: {
                    if !group.title.isEmpty {
                        HStack {
                            Text(group.title)
                            if let badge = group.badge { BadgeView(badge: badge) }
                        }
                    }
                } footer: {
                    VStack(alignment: .leading, spacing: 4) {
                        if let note = group.note { Text(note) }
                        if let link = group.link, let url = URL(string: link.url) { SwiftUI.Link(link.title, destination: url) }
                    }
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            if page.primary != nil || page.status != nil {
                Section {
                    if let primary = page.primary { PressButton(model: model, item: primary).buttonStyle(.borderedProminent) }
                    if let status = page.status { Text(status.text).foregroundStyle(color(status.tone)) }
                }
            }
        }
        .formStyle(.grouped)
    }
}

@available(iOS 16.0, macOS 13.0, *)
struct PressButton: View {
    let model: Model
    let item: Setting

    var body: some View {
        Button(item.title) { model.send("press", item.id) }.disabled(item.enabled == false)
    }
}

/// One control of a page; those the settings have too are `SettingRow`'s.
@available(iOS 16.0, macOS 13.0, *)
struct ItemView: View {
    let model: Model
    let item: Setting

    var body: some View {
        switch item.kind {
        case "text": TextItem(model: model, item: item)
        case "tokens": TokensItem(model: model, item: item)
        case "checks": checks
        case "range": RangeItem(model: model, item: item)
        case "button": PressButton(model: model, item: item)
        case "keys":
            HStack {
                Text(item.title)
                Spacer()
                Text(item.keys ?? "").font(.body.monospaced()).foregroundStyle(.secondary)
            }
            .accessibilityElement(children: .combine)
        default: SettingRow(model: model, item: item)
        }
    }

    @ViewBuilder private var checks: some View {
        let options = item.options ?? []
        HStack {
            Titled(item: item)
            Spacer()
            Button("All") { model.send("set", item.id, ["on": true]) }.disabled(options.allSatisfy { $0.on == true })
            Button("None") { model.send("set", item.id, ["on": false]) }.disabled(!options.contains { $0.on == true })
        }
        .buttonStyle(.borderless)
        .disabled(item.enabled == false)
        ForEach(options) { option in
            Toggle(isOn: Binding(get: { option.on ?? false }, set: { model.send("set", item.id, ["value": option.id, "on": $0]) })) {
                HStack {
                    if let color = option.color { Circle().fill(Color(hex: color)).frame(width: 10, height: 10).accessibilityHidden(true) }
                    Text(option.title)
                    Spacer()
                    if let count = option.count { Text(count).monospacedDigit().foregroundStyle(.secondary) }
                }
            }
            #if os(macOS)
            .toggleStyle(.checkbox)
            #endif
            .disabled(item.enabled == false)
        }
    }
}

/// A control's name with its hint under it.
@available(iOS 16.0, macOS 13.0, *)
struct Titled: View {
    let item: Setting

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(item.title)
            if !item.hint.isEmpty { Text(item.hint).font(.footnote).foregroundStyle(.secondary) }
        }
    }
}

@available(iOS 16.0, macOS 13.0, *)
private struct TextItem: View {
    let model: Model
    let item: Setting
    @State private var text = ""

    var body: some View {
        LabeledContent(item.title) {
            Group {
                if item.secure == true {
                    SecureField(item.title, text: $text, prompt: Text(item.placeholder ?? ""))
                } else {
                    TextField(item.title, text: $text, prompt: Text(item.placeholder ?? ""))
                }
            }
            .labelsHidden()
            .multilineTextAlignment(.trailing)
            .plainTyping()
        }
        .onAppear { text = item.value ?? "" }
        .onChange(of: item.revision) { _ in text = item.value ?? "" }
        .onChange(of: text) { text in
            if text != item.value { model.send("set", item.id, ["value": text]) }
        }
    }
}

/// Codes picked one by one, with suggestions while typing.
@available(iOS 16.0, macOS 13.0, *)
private struct TokensItem: View {
    let model: Model
    let item: Setting
    @State private var query = ""

    var body: some View {
        let picked = item.picked ?? []
        VStack(alignment: .leading, spacing: 8) {
            Titled(item: item)
            if !picked.isEmpty {
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 84), alignment: .leading)], alignment: .leading, spacing: 6) {
                    ForEach(picked) { token in
                        Button { model.send("set", item.id, ["value": token.id, "on": false]) } label: {
                            Label(token.title, systemImage: "xmark.circle.fill").lineLimit(1)
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                        .accessibilityLabel("Remove \(token.title)")
                    }
                }
            }
            TextField(item.title, text: $query, prompt: Text(item.placeholder ?? ""))
                .labelsHidden()
                .textFieldStyle(.roundedBorder)
                .plainTyping()
                .onSubmit { model.send("set", item.id, ["entry": query]) }
        }
        .onChange(of: query) { model.send("set", item.id, ["query": $0]) }
        .onChange(of: picked.count) { _ in query = "" }
        if !query.isEmpty {
            ForEach(item.options ?? []) { option in
                Button { model.send("set", item.id, ["value": option.id, "on": true]) } label: {
                    HStack {
                        Text(option.title)
                        Spacer()
                        if let count = option.count { Text(count).monospacedDigit().foregroundStyle(.secondary) }
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
        }
    }
}

/// A lowest and a highest value.
@available(iOS 16.0, macOS 13.0, *)
private struct RangeItem: View {
    let model: Model
    let item: Setting
    /// Both ends, while one is dragged.
    @State private var dragged: [Double]?

    var body: some View {
        VStack(alignment: .leading) {
            Titled(item: item)
            slider("Lowest", 0)
            slider("Highest", 1)
        }
    }

    private func slider(_ name: String, _ end: Int) -> some View {
        let now = dragged ?? [item.low ?? 0, item.high ?? 1]
        let value = Binding<Double>(get: { now[end] }, set: {
            var next = now
            next[end] = $0
            dragged = next
            model.send("set", item.id, ["low": next[0], "high": next[1]])
        })
        return Slider(value: value, in: (item.min ?? 0)...(item.max ?? 1), step: item.step ?? 1) {
            Text("\(item.title), \(name.lowercased())")
        } minimumValueLabel: {
            Text(name).font(.footnote).foregroundStyle(.secondary).frame(width: 56, alignment: .leading)
        } maximumValueLabel: {
            Text("")
        } onEditingChanged: { editing in
            if !editing { dragged = nil }
        }
        .labelsHidden()
    }
}

@available(iOS 16.0, macOS 13.0, *)
struct NoticeView: View {
    let model: Model
    let notice: Notice

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .firstTextBaseline) {
                Image(systemName: notice.tone == "bad" ? "exclamationmark.triangle.fill" : "arrow.down.circle.fill").foregroundStyle(color(notice.tone))
                Text(notice.title).font(.headline)
                Spacer()
                if let close = notice.close {
                    Button { model.send("press", close) } label: { Image(systemName: "xmark").frame(width: 28, height: 24).contentShape(Rectangle()) }
                        .buttonStyle(.plain)
                        .accessibilityLabel("Later")
                }
            }
            Text(notice.text).font(.subheadline).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            HStack {
                PressButton(model: model, item: notice.button).buttonStyle(.borderedProminent)
                if let copy = notice.copy {
                    Button(notice.copyTitle) {
                        #if os(macOS)
                        NSPasteboard.general.clearContents()
                        NSPasteboard.general.setString(copy, forType: .string)
                        #else
                        UIPasteboard.general.string = copy
                        #endif
                    }
                    .buttonStyle(.bordered)
                }
            }
        }
        .padding(12)
        .background(.quaternary, in: RoundedRectangle(cornerRadius: 10))
        .padding(.horizontal)
        .padding(.top, 18)
    }
}

/// The altitude over the flight, read by pointing at it.
@available(iOS 16.0, macOS 13.0, *)
struct ChartView: View {
    let model: Model
    let chart: AltitudeChart
    @State private var at: Double?

    var body: some View {
        if let empty = chart.empty {
            Text(empty).foregroundStyle(.secondary)
        } else {
            VStack(alignment: .leading, spacing: 8) {
                let point = at.flatMap { at in chart.points.min { abs($0.t - at) < abs($1.t - at) } }
                Text(point?.text ?? chart.zone).font(.footnote).monospacedDigit().foregroundStyle(.secondary)
                plot(point).frame(height: 150)
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(chart.summary)
            DisclosureGroup("Table") {
                Grid(alignment: .trailing, horizontalSpacing: 12, verticalSpacing: 4) {
                    ForEach(Array(([chart.columns] + chart.rows).enumerated()), id: \.offset) { row in
                        GridRow { ForEach(Array(row.element.enumerated()), id: \.offset) { Text($0.element).frame(maxWidth: .infinity, alignment: .trailing) } }
                            .foregroundStyle(row.offset == 0 ? .secondary : .primary)
                    }
                }
                .font(.footnote.monospacedDigit())
            }
        }
        if let export = chart.export {
            Menu(export.title) {
                Section(export.note) {
                    ForEach(export.formats) { format in Button("\(format.title) – \(format.hint)") { model.send("export", format.id) } }
                }
            }
            .fixedSize()
            .disabled(!export.enabled)
            .help(export.hint)
        }
    }

    private func plot(_ point: AltitudeChart.Point?) -> some View {
        Chart {
            ForEach(chart.points) { p in
                AreaMark(x: .value("Time", p.t), y: .value("Altitude", p.altitude))
                    .foregroundStyle(LinearGradient(colors: [.accentColor.opacity(0.35), .accentColor.opacity(0.03)], startPoint: .top, endPoint: .bottom))
                LineMark(x: .value("Time", p.t), y: .value("Altitude", p.altitude)).foregroundStyle(Color.accentColor)
            }
            if let point {
                RuleMark(x: .value("Time", point.t)).foregroundStyle(.secondary)
                PointMark(x: .value("Time", point.t), y: .value("Altitude", point.altitude)).foregroundStyle(Color.accentColor)
            }
        }
        .chartXScale(domain: (chart.points.first?.t ?? 0)...(chart.points.last?.t ?? 1))
        .chartYScale(domain: 0...chart.top)
        .chartXAxis { marks(chart.xTicks) }
        .chartYAxis { marks(chart.yTicks) }
        .chartOverlay { proxy in
            GeometryReader { space in
                let read = { (x: CGFloat) in at = proxy.value(atX: x - space[proxy.plotAreaFrame].minX) }
                Rectangle().fill(.clear).contentShape(Rectangle())
                    .onContinuousHover { phase in
                        if case .active(let place) = phase { read(place.x) } else { at = nil }
                    }
                    #if os(iOS)
                    // held first, or the list under the finger would not scroll
                    .gesture(LongPressGesture(minimumDuration: 0.15).sequenced(before: DragGesture(minimumDistance: 0)).onChanged { value in
                        if case .second(true, let drag?) = value { read(drag.location.x) }
                    }.onEnded { _ in at = nil })
                    #endif
            }
        }
    }

    private func marks(_ ticks: [AltitudeChart.Tick]) -> some AxisContent {
        AxisMarks(values: ticks.map(\.at)) { mark in
            AxisGridLine()
            AxisValueLabel { Text(ticks.indices.contains(mark.index) ? ticks[mark.index].text : "") }
        }
    }
}

@available(iOS 16.0, macOS 13.0, *)
struct SwatchView: View {
    let swatch: DetailRow.Swatch

    var body: some View {
        Path { path in
            path.move(to: CGPoint(x: 1.5, y: 6))
            path.addLine(to: CGPoint(x: 26.5, y: 6))
        }
        .stroke(LinearGradient(colors: swatch.colors.map { Color(hex: $0) }, startPoint: .leading, endPoint: .trailing), style: StrokeStyle(lineWidth: 3, lineCap: .round, dash: swatch.dashed ? [4, 6] : []))
        .frame(width: 28, height: 12)
        .accessibilityHidden(true)
    }
}

/// What lies over the map: what is under the pointer, and the speed limits' colours.
@available(iOS 16.0, macOS 13.0, *)
struct OverMapView: View {
    @ObservedObject var model: Model
    @ObservedObject private var pointer = Pointer.shared

    var body: some View {
        ZStack(alignment: .bottom) {
            Color.clear
            if let speeds = model.document?.speeds { legend(speeds) }
            if let hover = pointer.hover {
                Beside(point: CGPoint(x: hover.x, y: hover.y)) { HoverView(hover: hover) }
            }
        }
        .ignoresSafeArea()
        .allowsHitTesting(false)
    }

    private func legend(_ speeds: Speeds) -> some View {
        HStack(spacing: 10) {
            ForEach(speeds.bands, id: \.text) { band in
                VStack(spacing: 3) {
                    Capsule().fill(Color(hex: band.color)).frame(width: 26, height: 4)
                    Text(band.text).monospacedDigit()
                }
            }
            Text(speeds.unit).foregroundStyle(.secondary)
        }
        .font(.caption2)
        .padding(.horizontal, 12)
        .padding(.vertical, 7)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 10))
        #if os(iOS)
        // above the sheet at its lower two heights
        .frame(maxHeight: .infinity, alignment: .top)
        .padding(.top, 170)
        #else
        .padding(.leading, 352)
        .padding(.bottom, 32)
        #endif
    }
}

@available(iOS 16.0, macOS 13.0, *)
private struct HoverView: View {
    let hover: Hover

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            if let photo = hover.photo, let url = URL(string: photo) {
                Color.clear.frame(height: 120).overlay {
                    AsyncImage(url: url) { $0.resizable().scaledToFill() } placeholder: { Rectangle().fill(.quaternary) }
                }
                .clipShape(RoundedRectangle(cornerRadius: 6))
                if let credit = hover.credit { Text(credit).font(.caption2).foregroundStyle(.secondary) }
            }
            HStack {
                Text(hover.title).font(.headline)
                if let logo = hover.logo, let url = URL(string: logo) {
                    Spacer()
                    AsyncImage(url: url) { $0.resizable().scaledToFit() } placeholder: { Color.clear }
                        .frame(width: 22, height: 22).padding(2).background(.white, in: RoundedRectangle(cornerRadius: 5))
                }
            }
            ForEach(Array(hover.lines.enumerated()), id: \.offset) { line in
                Text(line.element.text).font(.subheadline).monospacedDigit().foregroundStyle(color(line.element.tone))
            }
            if let progress = hover.progress { ProgressView(value: progress) }
        }
        .padding(10)
        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 10))
        .shadow(radius: 6, y: 2)
    }
}

/// Puts its content beside the pointer, on the other side where it would leave the window.
@available(iOS 16.0, macOS 13.0, *)
private struct Beside: Layout {
    let point: CGPoint

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize { proposal.replacingUnspecifiedDimensions() }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let asked = ProposedViewSize(width: 272, height: nil)
        for view in subviews {
            let size = view.sizeThatFits(asked)
            func start(_ at: CGFloat, _ length: CGFloat, _ room: CGFloat) -> CGFloat {
                at + 16 + length <= room - 8 ? at + 16 : max(8, at - 16 - length)
            }
            view.place(at: CGPoint(x: bounds.minX + start(point.x, size.width, bounds.width), y: bounds.minY + start(point.y, size.height, bounds.height)), proposal: asked)
        }
    }
}

extension View {
    /// Codes, addresses and passwords: nothing corrected, nothing capitalized.
    @available(iOS 16.0, macOS 13.0, *)
    @ViewBuilder fileprivate func plainTyping() -> some View {
        #if os(iOS)
        self.autocorrectionDisabled().textInputAutocapitalization(.never)
        #else
        self.autocorrectionDisabled()
        #endif
    }
}

@available(iOS 16.0, macOS 13.0, *)
extension Color {
    /// `#rrggbb`.
    init(hex: String) {
        let n = UInt32(hex.dropFirst(), radix: 16) ?? 0x808080
        self.init(red: Double(n >> 16 & 255) / 255, green: Double(n >> 8 & 255) / 255, blue: Double(n & 255) / 255)
    }
}
