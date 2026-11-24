import SwiftUI

// Playback frame rate (conform): a clip can play, and be delivered to the editing application,
// at another rate than it was recorded at. 60 fps conformed to 24 plays as 2.5× slow motion and
// its DNGs carry FrameRate = 24, so Resolve imports it as slow motion without a retime. The core
// hides the clip's .wav while it is conformed (the sound no longer lines up).

enum PlaybackRate {
    /// Conform targets, in menu order.
    static let rates: [(num: UInt32, den: UInt32, label: String)] = [
        (24000, 1001, "23.976"), (24, 1, "24"), (25, 1, "25"), (30000, 1001, "29.97"), (30, 1, "30"),
    ]

    /// Menu tags: Auto, Native, then 1...rates.count for the rates, `customTag` for a stored rate
    /// that is not in the list.
    static let autoTag = -1
    static let nativeTag = 0
    static let customTag = 99

    static func tag(for f: CineFsClipFps) -> Int {
        switch f.choice {
        case 1: return nativeTag
        case 2:
            if let i = rates.firstIndex(where: { $0.num == f.num && $0.den == f.den }) { return i + 1 }
            return customTag
        default: return autoTag
        }
    }

    /// (choice, num, den) for `cinefs_clip_fps_set`.
    static func choice(for tag: Int) -> (UInt32, UInt32, UInt32) {
        if tag == nativeTag { return (1, 0, 0) }
        if tag >= 1 && tag <= rates.count { return (2, rates[tag - 1].num, rates[tag - 1].den) }
        return (0, 0, 0)
    }

    /// "24", "23.976", "29.97", "30.1".
    static func label(_ fps: Double) -> String {
        if abs(fps - fps.rounded()) < 0.005 { return String(Int(fps.rounded())) }
        let ntsc = abs(fps * 1.001 - (fps * 1.001).rounded()) < 0.002
        var s = String(format: ntsc ? "%.3f" : "%.2f", fps)
        while s.hasSuffix("0") { s.removeLast() }
        if s.hasSuffix(".") { s.removeLast() }
        return s
    }

    static func isConformed(_ f: CineFsClipFps) -> Bool {
        f.capture > 0 && abs(f.playback - f.capture) > 0.0005
    }
}

private let amber = Color(red: 0.96, green: 0.62, blue: 0.04)

/// The choices of the playback-rate menu (checkmark on the current one).
struct PlaybackRateMenuItems: View {
    let fps: CineFsClipFps
    let set: (Int) -> Void

    var body: some View {
        let current = PlaybackRate.tag(for: fps)
        let byRule = current == PlaybackRate.autoTag && PlaybackRate.isConformed(fps)
        Picker("Playback frame rate", selection: Binding(get: { current }, set: set)) {
            Text(byRule ? "Auto (\(PlaybackRate.label(fps.playback)) by HFR rule)" : "Auto").tag(PlaybackRate.autoTag)
            Text("Native (\(PlaybackRate.label(fps.capture)))").tag(PlaybackRate.nativeTag)
            Divider()
            ForEach(Array(PlaybackRate.rates.enumerated()), id: \.offset) { i, r in
                Text("\(r.label) fps").tag(i + 1)
            }
            if current == PlaybackRate.customTag {
                Text("\(PlaybackRate.label(fps.playback)) fps").tag(PlaybackRate.customTag)
            }
        }
        .pickerStyle(.inline)
        Divider()
        Text("Written to the DNG as FrameRate. Sound is off while conformed.")
    }
}

/// "30.1 → 24": the recorded rate, and the conformed one in amber.
struct FrameRateText: View {
    let fps: CineFsClipFps
    var suffix = ""
    /// Colour of an unconformed rate (the recorded rate of a conformed clip is always secondary).
    var plain: Color = .secondary

    var body: some View {
        Group {
            if PlaybackRate.isConformed(fps) {
                Text(PlaybackRate.label(fps.capture)).foregroundColor(.secondary)
                    + Text(" → ").foregroundColor(.secondary)
                    + Text(PlaybackRate.label(fps.playback) + suffix).foregroundColor(amber)
            } else {
                Text(PlaybackRate.label(fps.capture) + suffix).foregroundColor(plain)
            }
        }
        .lineLimit(1)
        .fixedSize()
    }
}

/// Transport-bar chip: shows the rates and opens the playback-rate menu.
struct FrameRateChip: View {
    let fps: CineFsClipFps
    let set: (Int) -> Void
    @State private var hover = false

    var body: some View {
        let on = PlaybackRate.isConformed(fps)
        Menu {
            PlaybackRateMenuItems(fps: fps, set: set)
        } label: {
            HStack(spacing: 4) {
                if on {
                    Image(systemName: "tortoise.fill").font(.system(size: 9.5))
                        .foregroundStyle(amber)
                }
                FrameRateText(fps: fps, suffix: " fps")
                Image(systemName: "chevron.down").font(.system(size: 7.5, weight: .bold))
                    .foregroundStyle(.tertiary)
            }
            .font(.system(size: 11.5, weight: .medium).monospacedDigit())
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .background(
                Capsule().fill(on ? amber.opacity(hover ? 0.22 : 0.15) : Color.primary.opacity(hover ? 0.10 : 0.05))
            )
            .overlay(Capsule().strokeBorder(on ? amber.opacity(0.45) : Color.primary.opacity(0.10), lineWidth: 0.5))
            .contentShape(Capsule())
        }
        .menuStyle(.button)
        .buttonStyle(.plain)
        .menuIndicator(.hidden)
        .fixedSize()
        .onHover { hover = $0 }
        .help(on
            ? "Plays and delivers at \(PlaybackRate.label(fps.playback)) fps (recorded at \(PlaybackRate.label(fps.capture))). Click to change."
            : "Playback frame rate. Pick a lower rate to play a high-frame-rate clip as slow motion, in the player and in Resolve.")
    }
}
