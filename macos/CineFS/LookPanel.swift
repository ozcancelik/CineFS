import SwiftUI

// MARK: - Model

/// The player's adjustments for one clip. Pure state: the player controller loads it from the
/// core and sends every change back through `onChange`.
final class LookModel: ObservableObject {
    @Published var exposure: Double = 0 { didSet { changed() } }
    @Published var wbAsShot = true { didSet { changed() } }
    @Published var kelvin: Double = 5600 { didSet { changed() } }
    @Published var tint: Double = 0 { didSet { changed() } }
    @Published var contrast: Double = 0 { didSet { changed() } }
    @Published var highlights: Double = 0 { didSet { changed() } }
    @Published var shadows: Double = 0 { didSet { changed() } }
    @Published var saturation: Double = 0 { didSet { changed() } }
    @Published var vibrance: Double = 0 { didSet { changed() } }
    @Published var clarity: Double = 0 { didSet { changed() } }
    @Published var highlightRecovery = false { didSet { changed() } }
    @Published var applyToDNG = false { didSet { changed() } }
    /// As-shot white balance (0 when the clip has no colour matrix: no custom white balance).
    @Published var asShotKelvin: Double = 0
    @Published var asShotTint: Double = 0

    var onChange: (() -> Void)?
    private var batching = false

    var canSetKelvin: Bool { asShotKelvin > 0 }
    var isNeutral: Bool {
        exposure == 0 && wbAsShot && contrast == 0 && highlights == 0 && shadows == 0
            && saturation == 0 && vibrance == 0 && clarity == 0 && !highlightRecovery
    }
    /// White balance shown on the sliders (the as-shot one until the user picks another).
    var shownKelvin: Double { wbAsShot && canSetKelvin ? asShotKelvin : kelvin }
    var shownTint: Double { wbAsShot && canSetKelvin ? asShotTint : tint }

    private func changed() {
        if !batching { onChange?() }
    }

    /// Applies several changes with a single `onChange`. Pass `notify: false` when loading.
    func batch(notify: Bool = true, _ body: () -> Void) {
        batching = true
        body()
        batching = false
        if notify { onChange?() }
    }

    func setKelvin(_ k: Double) {
        batch {
            if wbAsShot { tint = asShotTint }
            kelvin = k
            wbAsShot = false
        }
    }

    func setTint(_ t: Double) {
        batch {
            if wbAsShot { kelvin = asShotKelvin }
            tint = t
            wbAsShot = false
        }
    }

    func useAsShot() {
        batch {
            wbAsShot = true
            kelvin = asShotKelvin
            tint = asShotTint
        }
    }

    /// Back to neutral; the output choice stays as it is.
    func reset() {
        batch {
            exposure = 0
            wbAsShot = true
            kelvin = asShotKelvin > 0 ? asShotKelvin : 5600
            tint = asShotTint
            contrast = 0; highlights = 0; shadows = 0
            saturation = 0; vibrance = 0; clarity = 0
            highlightRecovery = false
        }
    }
}

// MARK: - Style

private enum LookStyle {
    static let accent = Color(red: 0.96, green: 0.62, blue: 0.04)   // CineFS amber
    static let panelWidth: CGFloat = 268
    static let hPad: CGFloat = 16
    static let track = Color.white.opacity(0.10)
    static let label = Color.white.opacity(0.82)
    static let value = Color.white.opacity(0.55)
    static let sectionTitle = Color.white.opacity(0.42)
    static let hairline = Color.white.opacity(0.07)
}

// MARK: - Panel

/// MLV App style adjustment sidebar for the player.
struct LookPanel: View {
    @ObservedObject var look: LookModel

    var body: some View {
        VStack(spacing: 0) {
            header
            Rectangle().fill(LookStyle.hairline).frame(height: 1)
            ScrollView(.vertical, showsIndicators: false) {
                VStack(spacing: 0) {
                    LookSection("RAW", tag: tag(dng: true), accessory: asShotButton) {
                        LookSliderRow(
                            label: "Exposure", value: $look.exposure, range: -4...4, step: 0.05,
                            defaultValue: 0, format: { signed($0, decimals: 2) })
                        if look.canSetKelvin {
                            LookSliderRow(
                                label: "Temperature",
                                value: Binding(get: { look.shownKelvin }, set: { look.setKelvin($0) }),
                                range: 2000...12000, step: 50, defaultValue: nil,
                                format: { "\(Int($0.rounded())) K" },
                                mapping: .mired, track: .gradient([
                                    Color(red: 0.35, green: 0.55, blue: 1.0), Color(white: 0.85),
                                    Color(red: 1.0, green: 0.68, blue: 0.25),
                                ]),
                                onReset: { look.useAsShot() })
                            LookSliderRow(
                                label: "Tint",
                                value: Binding(get: { look.shownTint }, set: { look.setTint($0) }),
                                range: -150...150, step: 1, defaultValue: nil,
                                format: { signed($0, decimals: 0) },
                                track: .gradient([
                                    Color(red: 0.35, green: 0.85, blue: 0.40), Color(white: 0.85),
                                    Color(red: 0.95, green: 0.40, blue: 0.85),
                                ]),
                                onReset: { look.useAsShot() })
                        } else {
                            Text("White balance: as shot (this clip has no colour matrix).")
                                .font(.system(size: 11))
                                .foregroundStyle(LookStyle.value)
                                .frame(maxWidth: .infinity, alignment: .leading)
                        }
                    }
                    LookSection("Tone", tag: tag(dng: false)) {
                        percentRow("Contrast", $look.contrast)
                        percentRow("Highlights", $look.highlights)
                        percentRow("Shadows", $look.shadows)
                        LookToggleRow(label: "Highlight recovery", isOn: $look.highlightRecovery)
                    }
                    LookSection("Presence", tag: tag(dng: false), last: true) {
                        percentRow("Clarity", $look.clarity)
                        percentRow("Vibrance", $look.vibrance)
                        percentRow("Saturation", $look.saturation)
                    }
                }
            }
        }
        .frame(width: LookStyle.panelWidth)
        .background(Color(white: 0.115))
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Adjustments")
                    .font(.system(size: 13, weight: .semibold))
                    .foregroundStyle(.white.opacity(0.92))
                Spacer()
                Button { look.reset() } label: {
                    Image(systemName: "arrow.counterclockwise")
                        .font(.system(size: 11.5, weight: .medium))
                        .frame(width: 22, height: 22)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .foregroundStyle(look.isNeutral ? .white.opacity(0.22) : .white.opacity(0.75))
                .disabled(look.isNeutral)
                .help("Reset all adjustments")
            }
            OutputSwitch(applyToDNG: $look.applyToDNG)
            Text(look.applyToDNG
                 ? "Exposure and white balance are written to the DNG."
                 : "Adjustments are shown in this player only.")
                .font(.system(size: 10.5))
                .foregroundStyle(.white.opacity(0.40))
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(.horizontal, LookStyle.hPad)
        .padding(.top, 14)
        .padding(.bottom, 14)
    }

    @ViewBuilder private var asShotButton: some View {
        if look.canSetKelvin && !look.wbAsShot {
            Button("As Shot WB") { look.useAsShot() }
                .buttonStyle(.plain)
                .font(.system(size: 10.5, weight: .medium))
                .foregroundStyle(LookStyle.accent)
                .help("Back to the white balance the clip was shot with")
        }
    }

    /// Where a section's values go; only shown when "Apply to DNG" is on.
    private func tag(dng: Bool) -> SectionTag? {
        guard look.applyToDNG else { return nil }
        return dng ? .dng : .previewOnly
    }

    private func percentRow(_ label: String, _ value: Binding<Double>) -> some View {
        LookSliderRow(label: label, value: value, range: -100...100, step: 1, defaultValue: 0,
                      format: { signed($0, decimals: 0) })
    }
}

private func signed(_ v: Double, decimals: Int) -> String {
    let s = String(format: "%.\(decimals)f", abs(v))
    if Double(s) == 0 { return String(format: "%.\(decimals)f", 0.0) }
    return (v > 0 ? "+" : "−") + s
}

// MARK: - Output switch

private struct OutputSwitch: View {
    @Binding var applyToDNG: Bool
    @Namespace private var ns

    var body: some View {
        HStack(spacing: 2) {
            segment("Preview", selected: !applyToDNG) { applyToDNG = false }
            segment("Apply to DNG", selected: applyToDNG) { applyToDNG = true }
        }
        .padding(2)
        .background(RoundedRectangle(cornerRadius: 7, style: .continuous).fill(Color.white.opacity(0.06)))
    }

    private func segment(_ title: String, selected: Bool, action: @escaping () -> Void) -> some View {
        Button(action: { withAnimation(.easeOut(duration: 0.15)) { action() } }) {
            Text(title)
                .font(.system(size: 11.5, weight: selected ? .semibold : .regular))
                .foregroundStyle(selected ? Color.white : Color.white.opacity(0.55))
                .frame(maxWidth: .infinity)
                .frame(height: 24)
                .background {
                    if selected {
                        RoundedRectangle(cornerRadius: 5.5, style: .continuous)
                            .fill(Color.white.opacity(0.14))
                            .matchedGeometryEffect(id: "sel", in: ns)
                    }
                }
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}

// MARK: - Section

enum SectionTag { case dng, previewOnly }

private struct LookSection<Content: View, Accessory: View>: View {
    let title: String
    let tag: SectionTag?
    let last: Bool
    let accessory: Accessory
    let content: Content
    @AppStorage private var collapsed: Bool

    init(_ title: String, tag: SectionTag?, last: Bool = false,
         @ViewBuilder accessory: () -> Accessory = { EmptyView() },
         @ViewBuilder content: () -> Content) {
        self.title = title
        self.tag = tag
        self.last = last
        self.accessory = accessory()
        self.content = content()
        _collapsed = AppStorage(wrappedValue: false, "com.ozcancelik.cinefs.look.collapsed.\(title)")
    }

    init(_ title: String, tag: SectionTag?, last: Bool = false, accessory: Accessory,
         @ViewBuilder content: () -> Content) {
        self.init(title, tag: tag, last: last, accessory: { accessory }, content: content)
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 6) {
                Button {
                    withAnimation(.easeInOut(duration: 0.18)) { collapsed.toggle() }
                } label: {
                    HStack(spacing: 6) {
                        Image(systemName: "chevron.right")
                            .font(.system(size: 8.5, weight: .bold))
                            .rotationEffect(.degrees(collapsed ? 0 : 90))
                            .foregroundStyle(LookStyle.sectionTitle)
                            .frame(width: 10)
                        Text(title.uppercased())
                            .font(.system(size: 10.5, weight: .semibold))
                            .tracking(0.7)
                            .foregroundStyle(LookStyle.sectionTitle)
                        Spacer(minLength: 0)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                accessory
                if let tag { TagPill(tag: tag) }
            }
            .frame(height: 34)

            if !collapsed {
                VStack(spacing: 12) { content }
                    .padding(.bottom, 14)
                    .transition(.opacity)
            }
        }
        .padding(.horizontal, LookStyle.hPad)
        .overlay(alignment: .bottom) {
            if !last { Rectangle().fill(LookStyle.hairline).frame(height: 1) }
        }
        .clipped()
    }
}

private struct TagPill: View {
    let tag: SectionTag
    var body: some View {
        let dng = tag == .dng
        Text(dng ? "DNG" : "Preview")
            .font(.system(size: 9, weight: .semibold))
            .tracking(0.3)
            .foregroundStyle(dng ? LookStyle.accent : Color.white.opacity(0.45))
            .padding(.horizontal, 5)
            .frame(height: 15)
            .background(
                Capsule().fill(dng ? LookStyle.accent.opacity(0.14) : Color.white.opacity(0.07))
            )
    }
}

// MARK: - Rows

enum SliderTrack { case plain, gradient([Color]) }
enum SliderMapping { case linear, mired }

/// Label + editable value on top, a thin custom slider below. Double-click resets.
private struct LookSliderRow: View {
    let label: String
    @Binding var value: Double
    let range: ClosedRange<Double>
    let step: Double
    /// Value restored by double-click (and the "zero" mark of bipolar sliders).
    let defaultValue: Double?
    let format: (Double) -> String
    var mapping: SliderMapping = .linear
    var track: SliderTrack = .plain
    var onReset: (() -> Void)? = nil

    var body: some View {
        VStack(spacing: 5) {
            HStack(alignment: .firstTextBaseline) {
                Text(label)
                    .font(.system(size: 12))
                    .foregroundStyle(isDefault ? LookStyle.label.opacity(0.85) : LookStyle.label)
                Spacer()
                ValueField(value: $value, range: range, step: step, format: format)
                    .foregroundStyle(isDefault ? LookStyle.value : Color.white.opacity(0.9))
            }
            ThinSlider(value: $value, range: range, step: step, origin: defaultValue,
                       mapping: mapping, track: track)
        }
        .contentShape(Rectangle())
        .onTapGesture(count: 2) { reset() }
        .help("Double-click to reset")
    }

    private var isDefault: Bool { defaultValue.map { value == $0 } ?? false }

    private func reset() {
        if let onReset { onReset() } else if let d = defaultValue { value = d }
    }
}

private struct LookToggleRow: View {
    let label: String
    @Binding var isOn: Bool
    var body: some View {
        HStack {
            Text(label).font(.system(size: 12)).foregroundStyle(LookStyle.label)
            Spacer()
            MiniSwitch(isOn: $isOn)
        }
        .contentShape(Rectangle())
        .onTapGesture { isOn.toggle() }
    }
}

/// Small switch in the panel's own style (the system one is heavier than everything around it).
private struct MiniSwitch: View {
    @Binding var isOn: Bool
    var body: some View {
        ZStack(alignment: isOn ? .trailing : .leading) {
            Capsule()
                .fill(isOn ? LookStyle.accent : Color.white.opacity(0.14))
                .frame(width: 26, height: 15)
            Circle()
                .fill(Color.white)
                .frame(width: 11, height: 11)
                .shadow(color: .black.opacity(0.35), radius: 1, y: 0.5)
                .padding(2)
        }
        .animation(.easeOut(duration: 0.15), value: isOn)
        .accessibilityElement()
        .accessibilityAddTraits(.isButton)
        .accessibilityValue(isOn ? "On" : "Off")
    }
}

/// Numeric value that becomes editable on click (Return applies, Escape cancels).
private struct ValueField: View {
    @Binding var value: Double
    let range: ClosedRange<Double>
    let step: Double
    let format: (Double) -> String
    @State private var editing = false
    @State private var text = ""
    @FocusState private var focused: Bool

    var body: some View {
        Group {
            if editing {
                TextField("", text: $text)
                    .textFieldStyle(.plain)
                    .multilineTextAlignment(.trailing)
                    .focused($focused)
                    .onSubmit(commit)
                    .onExitCommand { editing = false }
                    .onChange(of: focused) { f in if !f { commit() } }
                    .onAppear { focused = true }
            } else {
                Text(format(value))
                    .onTapGesture {
                        text = format(value).replacingOccurrences(of: " K", with: "")
                            .replacingOccurrences(of: "−", with: "-")
                        editing = true
                    }
            }
        }
        .font(.system(size: 11.5).monospacedDigit())
        .frame(width: 64, alignment: .trailing)
    }

    private func commit() {
        guard editing else { return }
        editing = false
        let cleaned = text.replacingOccurrences(of: "−", with: "-")
            .replacingOccurrences(of: ",", with: ".")
            .filter { "0123456789.-+".contains($0) }
        if let v = Double(cleaned) {
            value = min(max((v / step).rounded() * step, range.lowerBound), range.upperBound)
        }
    }
}

/// 3 pt track, a filled span from the origin to the thumb, and a small white thumb.
private struct ThinSlider: View {
    @Binding var value: Double
    let range: ClosedRange<Double>
    let step: Double
    let origin: Double?
    let mapping: SliderMapping
    let track: SliderTrack
    @State private var dragging = false

    private let thumb: CGFloat = 11

    private func position(_ v: Double) -> Double {
        switch mapping {
        case .linear:
            return (v - range.lowerBound) / (range.upperBound - range.lowerBound)
        case .mired:
            let a = 1 / range.lowerBound, b = 1 / range.upperBound
            return (a - 1 / v) / (a - b)
        }
    }

    private func value(at p: Double) -> Double {
        let p = min(max(p, 0), 1)
        let v: Double
        switch mapping {
        case .linear:
            v = range.lowerBound + p * (range.upperBound - range.lowerBound)
        case .mired:
            let a = 1 / range.lowerBound, b = 1 / range.upperBound
            v = 1 / (a - p * (a - b))
        }
        return min(max((v / step).rounded() * step, range.lowerBound), range.upperBound)
    }

    var body: some View {
        GeometryReader { geo in
            let usable = geo.size.width - thumb
            let x = thumb / 2 + CGFloat(position(value)) * usable
            let midY = geo.size.height / 2
            ZStack(alignment: .topLeading) {
                trackView
                    .frame(width: geo.size.width, height: 3)
                    .clipShape(Capsule())
                    .offset(y: midY - 1.5)
                if case .plain = track {
                    let ox = thumb / 2 + CGFloat(position(origin ?? range.lowerBound)) * usable
                    if let _ = origin {
                        Rectangle().fill(Color.white.opacity(0.28))
                            .frame(width: 1, height: 7)
                            .offset(x: ox - 0.5, y: midY - 3.5)
                    }
                    Capsule().fill(LookStyle.accent.opacity(0.9))
                        .frame(width: abs(x - ox), height: 3)
                        .offset(x: min(x, ox), y: midY - 1.5)
                }
                Circle()
                    .fill(Color.white)
                    .frame(width: thumb, height: thumb)
                    .shadow(color: .black.opacity(0.45), radius: 1.5, y: 0.5)
                    .scaleEffect(dragging ? 1.18 : 1)
                    .offset(x: x - thumb / 2, y: midY - thumb / 2)
                    .animation(.easeOut(duration: 0.12), value: dragging)
            }
            .contentShape(Rectangle())
            .gesture(
                DragGesture(minimumDistance: 0)
                    .onChanged { g in
                        dragging = true
                        value = self.value(at: Double((g.location.x - thumb / 2) / usable))
                    }
                    .onEnded { _ in dragging = false }
            )
        }
        .frame(height: 14)
    }

    @ViewBuilder private var trackView: some View {
        switch track {
        case .plain:
            LookStyle.track
        case .gradient(let colors):
            LinearGradient(colors: colors, startPoint: .leading, endPoint: .trailing).opacity(0.55)
        }
    }
}
