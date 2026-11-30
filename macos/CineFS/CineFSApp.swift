import AppKit
import Foundation
import SwiftUI
import UniformTypeIdentifiers

// MARK: - Logging (shared Rust logger: ~/Library/Logs/CineFS/cinefs.log)

func cineLog(_ level: String, _ message: String) {
    level.withCString { l in message.withCString { m in cinefs_log(l, m) } }
}

struct ResolveResultPayload: Codable {
    let status: String
    let count: Int
    let message: String
    var parApplied: Int? = nil
    var parTotal: Int? = nil
}

// MARK: - Design tokens

/// One accent colour (CineFS amber); colour is used only where it carries meaning.
enum Tone { case neutral, good, accent }

/// Clickable payload/processing pill that opens a live per-clip RAW override popover.
struct ClipSettingsPill: View {
    @ObservedObject var item: ActiveMountItem
    let clipIndex: Int
    let clip: MountedClipInfo
    let pillText: String
    let pillHelp: String
    let tone: Tone

    @State private var showPopover = false
    @State private var stretchBake: Bool = true
    @State private var stretchOverride: Int = 0
    @State private var focusMode: Int = 1
    @State private var dualIsoMode: Int = 1
    @State private var badPixelsMode: Int = 1
    @State private var stripeMode: Int = 1

    private func syncFromClip() {
        stretchBake = clip.stretchBaked
        stretchOverride = clip.stretchOverride ?? 0
        focusMode = clip.focusMode ?? 1
        dualIsoMode = clip.dualIsoMode ?? 1
        badPixelsMode = clip.badPixelsMode ?? 1
        stripeMode = clip.stripeMode ?? 1
    }

    private func apply() {
        guard showPopover else { return }
        item.reconfigureClip(
            index: clipIndex,
            stretchBake: stretchBake,
            stretchOverride: stretchOverride,
            focusMode: focusMode,
            dualIsoMode: dualIsoMode,
            badPixelsMode: badPixelsMode,
            stripeMode: stripeMode
        )
    }

    var body: some View {
        Button {
            syncFromClip()
            showPopover.toggle()
        } label: {
            HStack(spacing: 4) {
                Pill(text: pillText, tone: tone)
                Image(systemName: "slider.horizontal.3")
                    .font(.system(size: 9))
                    .foregroundStyle(.tertiary)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(pillHelp + " Click to adjust RAW settings for this clip live.")
        .popover(isPresented: $showPopover, arrowEdge: .trailing) {
            popoverContent
        }
    }

    private func row<C: View>(_ title: String, @ViewBuilder content: () -> C) -> some View {
        HStack {
            Text(title)
                .font(.system(size: 11.5))
                .foregroundStyle(.secondary)
                .frame(width: 96, alignment: .leading)
            content()
                .frame(width: 136, alignment: .leading)
        }
    }

    private var popoverContent: some View {
        VStack(alignment: .leading, spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                Text(clip.folderName)
                    .font(.system(size: 11.5, weight: .semibold, design: .monospaced))
                    .lineLimit(1)
                    .truncationMode(.middle)
                Text("Live RAW overrides for this clip only")
                    .font(.system(size: 10.5))
                    .foregroundStyle(.secondary)
            }

            Divider()

            VStack(alignment: .leading, spacing: 7) {
                row("Focus pixels") {
                    Picker("", selection: $focusMode) {
                        Text("Auto").tag(1)
                        Text("Map").tag(2)
                        Text("Off").tag(0)
                    }
                    .labelsHidden().pickerStyle(.menu).controlSize(.small)
                    .onChange(of: focusMode) { _ in apply() }
                }
                row("Dual ISO") {
                    Picker("", selection: $dualIsoMode) {
                        Text("Auto").tag(1)
                        Text("Off").tag(0)
                    }
                    .labelsHidden().pickerStyle(.menu).controlSize(.small)
                    .onChange(of: dualIsoMode) { _ in apply() }
                }
                row("Hot pixels") {
                    Picker("", selection: $badPixelsMode) {
                        Text("Auto").tag(1)
                        Text("Off").tag(0)
                    }
                    .labelsHidden().pickerStyle(.menu).controlSize(.small)
                    .onChange(of: badPixelsMode) { _ in apply() }
                }
                row("Vertical stripes") {
                    Picker("", selection: $stripeMode) {
                        Text("Auto").tag(1)
                        Text("Force").tag(2)
                        Text("Off").tag(0)
                    }
                    .labelsHidden().pickerStyle(.menu).controlSize(.small)
                    .onChange(of: stripeMode) { _ in apply() }
                }
                row("Stretch") {
                    Picker("", selection: $stretchBake) {
                        Text("Baked into DNG").tag(true)
                        Text("Metadata only").tag(false)
                    }
                    .labelsHidden().pickerStyle(.menu).controlSize(.small)
                    .onChange(of: stretchBake) { _ in apply() }
                }
                row("Override") {
                    Picker("", selection: $stretchOverride) {
                        Text("Auto").tag(0)
                        Text("Off").tag(1)
                        Text("Horizontal ×3").tag(2)
                        Text("Vertical ×1.67").tag(3)
                        Text("Vertical ×3").tag(4)
                    }
                    .labelsHidden().pickerStyle(.menu).controlSize(.small)
                    .onChange(of: stretchOverride) { _ in apply() }
                }
            }

            Divider()

            Text("Changes take effect immediately here. If already imported in DaVinci Resolve, refresh or re-import this clip.")
                .font(.system(size: 10))
                .foregroundStyle(.tertiary)
                .fixedSize(horizontal: false, vertical: true)
        }
        .padding(12)
        .frame(width: 268)
    }
}

struct Pill: View {
    let text: String
    var tone: Tone = .neutral

    private var fg: Color {
        switch tone {
        case .neutral: return .secondary
        case .good: return Color(red: 0.30, green: 0.72, blue: 0.52)
        case .accent: return Color(red: 0.91, green: 0.66, blue: 0.20)
        }
    }

    var body: some View {
        Text(text)
            .font(.system(size: 10.5, weight: .medium))
            .foregroundStyle(fg)
            .padding(.horizontal, 7)
            .padding(.vertical, 2.5)
            .background(
                RoundedRectangle(cornerRadius: 5)
                    .fill(tone == .neutral ? Color.primary.opacity(0.06) : fg.opacity(0.12))
            )
            .overlay(
                RoundedRectangle(cornerRadius: 5)
                    .strokeBorder(tone == .neutral ? Color.primary.opacity(0.10) : fg.opacity(0.35), lineWidth: 0.5)
            )
    }
}

// MARK: - Data Models

struct MountedClipInfo: Codable, Identifiable {
    var id: String { folderName }
    let folderName: String
    let cameraModel: String
    let width: Int
    let height: Int
    /// Stretched clips only: the recorded size (stretch baked) or the displayed size (metadata).
    let altWidth: Int?
    let altHeight: Int?
    let altIsSource: Bool?
    let bitsPerPixel: Int
    let fps: Double
    let frameCount: Int
    let hasAudio: Bool
    let payloadMode: String
    let stretch: Double
    let stretchAxis: String
    let stretchBaked: Bool
    let stretchSource: String
    let blackLevel: Int
    let whiteLevel: Int
    let levelSource: String
    let focusPixels: Int
    let focusSource: String?
    let dualIsoEv: Double?
    let hotPixels: Int?
    let deadPixels: Int?
    let stripeGainPct: Double?
    let stretchOverride: Int?
    let focusMode: Int?
    let dualIsoMode: Int?
    let badPixelsMode: Int?
    let stripeMode: Int?
}

struct MountSummaryPayload: Codable {
    let sourcePath: String
    let sourcePaths: [String]
    let mountPoint: String
    let nfsPort: UInt16
    let totalBytes: UInt64
    let totalFiles: UInt64
    let indexTimeMs: Double
    let clips: [MountedClipInfo]
}

final class ActiveMountItem: Identifiable, ObservableObject {
    let id = UUID()
    let handle: OpaquePointer
    let summary: MountSummaryPayload
    let mountedAt = Date()

    @Published var clips: [MountedClipInfo]
    @Published var clipRevisions: [Int: Int] = [:]
    /// Maps clip `folderName` -> `clipRevision` at the moment it was imported into DaVinci Resolve.
    @Published var resolveImportedRev: [String: Int] = [:]
    @Published var cacheHits: UInt64 = 0
    @Published var cacheMisses: UInt64 = 0
    @Published var cachePrefetched: UInt64 = 0
    @Published var cacheBytes: Int = 0

    /// Live frame rates per clip (capture / playback / per-clip choice).
    @Published var fps: [Int: CineFsClipFps] = [:]

    init(handle: OpaquePointer, summary: MountSummaryPayload) {
        self.handle = handle
        self.summary = summary
        self.clips = summary.clips
        refreshFps()
    }

    /// Re-reads every clip's frame rates. Clips whose playback rate changed are flagged as
    /// changed since their Resolve import (their DNG FrameRate differs now).
    func refreshFps() {
        for i in clips.indices {
            var f = CineFsClipFps()
            guard cinefs_clip_fps_get(handle, i, &f) != 0 else { continue }
            if let old = fps[i], abs(old.playback - f.playback) > 0.0005 {
                clipRevisions[i, default: 0] += 1
            }
            if fps[i].map({ $0.playback != f.playback || $0.choice != f.choice || $0.num != f.num || $0.den != f.den }) ?? true {
                fps[i] = f
            }
        }
    }

    /// Sets clip `index`'s playback rate from a `PlaybackRate` menu tag.
    func setPlaybackRate(index: Int, tag: Int) {
        let (choice, num, den) = PlaybackRate.choice(for: tag)
        _ = cinefs_clip_fps_set(handle, index, choice, num, den)
        refreshFps()
    }

    // Thumbnails: rendered on demand off the main thread. The lock + closed flag guarantee the C
    // handle is never used after unmount has started.
    private let thumbLock = NSLock()
    private var thumbClosed = false
    private var thumbCache: [Int: NSImage] = [:]

    func closeThumbnails() {
        thumbLock.lock()
        thumbClosed = true
        thumbLock.unlock()
    }

    private func makeImage(_ buf: UnsafeMutablePointer<UInt8>, _ w: UInt32, _ h: UInt32) -> NSImage? {
        let len = Int(w) * Int(h) * 4
        let data = Data(bytes: buf, count: len)
        cinefs_free_buffer(buf, len)
        guard let provider = CGDataProvider(data: data as CFData),
              let cg = CGImage(
                width: Int(w), height: Int(h), bitsPerComponent: 8, bitsPerPixel: 32,
                // Tagged sRGB, not Rec.709: the player's Metal layer shows the same Rec.709-encoded
                // values untagged (≈ sRGB), and a 709 tag would make ColorSync darken the preview.
                bytesPerRow: Int(w) * 4, space: CGColorSpace(name: CGColorSpace.sRGB)!,
                bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue),
                provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent)
        else { return nil }
        return NSImage(cgImage: cg, size: NSSize(width: Int(w), height: Int(h)))
    }

    /// Blocking (~50-150 ms first time): call from a background task.
    func thumbnail(index: Int) -> NSImage? {
        thumbLock.lock()
        defer { thumbLock.unlock() }
        if thumbClosed { return nil }
        if let img = thumbCache[index] { return img }
        var w: UInt32 = 0
        var h: UInt32 = 0
        guard let buf = cinefs_clip_thumbnail(handle, index, 320, &w, &h),
              let img = makeImage(buf, w, h) else { return nil }
        thumbCache[index] = img
        return img
    }

    // Hover scrubbing: frames are quantised to `scrubBuckets` positions per clip so they can be cached,
    // and only the newest request decodes (older ones that waited on the lock are dropped).
    static let scrubBuckets = 48

    /// Frame shown for scrub position `bucket`.
    static func scrubFrame(bucket: Int, frameCount: Int) -> Int {
        let n = max(1, min(frameCount, scrubBuckets))
        return n > 1 ? bucket * (frameCount - 1) / (n - 1) : 0
    }
    private let genLock = NSLock()
    private var latestScrub = 0
    private var scrubCache: [Int: NSImage] = [:]

    func nextScrubToken() -> Int {
        genLock.lock()
        defer { genLock.unlock() }
        latestScrub += 1
        return latestScrub
    }

    private func isLatestScrub(_ t: Int) -> Bool {
        genLock.lock()
        defer { genLock.unlock() }
        return t == latestScrub
    }

    func cachedScrub(clip: Int, bucket: Int) -> NSImage? {
        thumbLock.lock()
        defer { thumbLock.unlock() }
        return scrubCache[clip * 1000 + bucket]
    }

    /// Blocking: call from a background task. `nil` if superseded by a newer request or on failure.
    func scrubImage(clip: Int, bucket: Int, frameCount: Int, token: Int) -> NSImage? {
        thumbLock.lock()
        defer { thumbLock.unlock() }
        if thumbClosed { return nil }
        let key = clip * 1000 + bucket
        if let img = scrubCache[key] { return img }
        if !isLatestScrub(token) { return nil }
        let frame = ActiveMountItem.scrubFrame(bucket: bucket, frameCount: frameCount)
        var w: UInt32 = 0
        var h: UInt32 = 0
        guard let buf = cinefs_clip_frame_preview(handle, clip, frame, 320, &w, &h),
              let img = makeImage(buf, w, h) else { return nil }
        scrubCache[key] = img
        return img
    }

    /// Reconfigures a single clip live without unmounting, refreshes its summary, and invalidates
    /// its cached thumbnail & scrub previews.
    func reconfigureClip(
        index: Int,
        stretchBake: Bool,
        stretchOverride: Int,
        focusMode: Int,
        dualIsoMode: Int,
        badPixelsMode: Int,
        stripeMode: Int
    ) {
        let h = handle
        Task.detached(priority: .userInitiated) { [weak self] in
            guard let self else { return }
            self.thumbLock.lock()
            let closed = self.thumbClosed
            self.thumbLock.unlock()
            if closed { return }

            guard let rawPtr = cinefs_reconfigure_clip(
                h,
                index,
                stretchBake ? 1 : 0,
                UInt32(stretchOverride),
                UInt32(focusMode),
                UInt32(dualIsoMode),
                UInt32(badPixelsMode),
                UInt32(stripeMode)
            ) else { return }
            let jsonStr = String(cString: rawPtr)
            cinefs_free_string(rawPtr)
            guard let data = jsonStr.data(using: .utf8),
                  let updated = try? JSONDecoder().decode(MountedClipInfo.self, from: data)
            else { return }

            self.thumbLock.lock()
            self.thumbCache.removeValue(forKey: index)
            let lo = index * 1000
            let hi = lo + 1000
            self.scrubCache = self.scrubCache.filter { $0.key < lo || $0.key >= hi }
            self.thumbLock.unlock()

            await MainActor.run {
                if index < self.clips.count {
                    self.clips[index] = updated
                    self.clipRevisions[index, default: 0] += 1
                }
            }
        }
    }

    /// A clip's look changed what its DNG files contain: drop its cached previews and bump its
    /// revision (refreshes the thumbnail and flags the clip as changed since the Resolve import).
    func lookChangedDNG(index: Int) {
        thumbLock.lock()
        thumbCache.removeValue(forKey: index)
        let lo = index * 1000
        let hi = lo + 1000
        scrubCache = scrubCache.filter { $0.key < lo || $0.key >= hi }
        thumbLock.unlock()
        clipRevisions[index, default: 0] += 1
    }

    func markResolveImported(folder: String) {
        if let idx = clips.firstIndex(where: { $0.folderName == folder }) {
            resolveImportedRev[folder] = clipRevisions[idx] ?? 0
        }
    }

    func markAllResolveImported() {
        for (idx, clip) in clips.enumerated() {
            resolveImportedRev[clip.folderName] = clipRevisions[idx] ?? 0
        }
    }

    func refreshStats() {
        var hits: UInt64 = 0
        var misses: UInt64 = 0
        var prefetched: UInt64 = 0
        var bytes: Int = 0
        cinefs_mount_cache_stats(handle, &hits, &misses, &prefetched, &bytes)
        if hits != cacheHits || misses != cacheMisses || prefetched != cachePrefetched || bytes != cacheBytes {
            cacheHits = hits
            cacheMisses = misses
            cachePrefetched = prefetched
            cacheBytes = bytes
        }
    }
}


// MARK: - GPU Player

/// NSView the wgpu surface renders into. Forwards size changes and key presses.
final class PlayerSurfaceView: NSView {
    var onResize: ((UInt32, UInt32) -> Void)?
    var onKey: ((NSEvent) -> Bool)?

    override var acceptsFirstResponder: Bool { true }
    override func viewDidMoveToWindow() {
        wantsLayer = true
        window?.makeFirstResponder(self)
    }
    override func layout() {
        super.layout()
        let px = convertToBacking(bounds)
        onResize?(UInt32(max(1, px.width)), UInt32(max(1, px.height)))
    }
    override func keyDown(with event: NSEvent) {
        if onKey?(event) != true { super.keyDown(with: event) }
    }
}

struct PlayerSurface: NSViewRepresentable {
    let controller: PlayerController
    func makeNSView(context: Context) -> PlayerSurfaceView {
        let v = PlayerSurfaceView()
        v.onResize = { [weak controller] w, h in controller?.resize(w, h) }
        v.onKey = { [weak controller] e in controller?.handleKey(e) ?? false }
        controller.attach(view: v)
        return v
    }
    func updateNSView(_ nsView: PlayerSurfaceView, context: Context) {}
}

@MainActor
final class PlayerController: ObservableObject {
    private(set) weak var item: ActiveMountItem?
    let clipIndex: Int
    private let startFrame: Int
    let title: String
    private(set) var player: OpaquePointer?
    private var timer: Timer?
    private var statusTimer: Timer?
    private var pendingSize: (UInt32, UInt32) = (1, 1)

    @Published var position: Double = 0
    @Published var frameCount: Int = 1
    @Published var fps: Double = 24
    @Published var playing = false
    @Published var dropped: UInt64 = 0
    @Published var looping = true
    @Published var error: String?
    @Published var hasAudio = false
    /// The clip has sound (it may still be off while the clip is conformed).
    @Published var sourceHasAudio = false
    @Published var clipFps = CineFsClipFps()
    /// Still frame export status in the transport bar (see StillExport.swift).
    @Published var still: StillStatus?
    var stillClear: DispatchWorkItem?

    private static let volumeKey = "com.ozcancelik.cinefs.playerVolume"
    private static let mutedKey = "com.ozcancelik.cinefs.playerMuted"

    /// Shared by every player window and remembered across launches.
    @Published var volume: Double = UserDefaults.standard.object(forKey: PlayerController.volumeKey) as? Double ?? 1.0 {
        didSet { UserDefaults.standard.set(volume, forKey: Self.volumeKey); applyVolume() }
    }
    @Published var muted: Bool = UserDefaults.standard.bool(forKey: PlayerController.mutedKey) {
        didSet { UserDefaults.standard.set(muted, forKey: Self.mutedKey); applyVolume() }
    }

    private static let outputKey = "com.ozcancelik.cinefs.playerOutput"

    /// Preview output transform (0 = Rec.709), shared by every player window and remembered.
    @Published var output: Int = {
        let v = UserDefaults.standard.integer(forKey: PlayerController.outputKey)
        return v >= 0 && v < OutputTransforms.count ? v : 0
    }() {
        didSet { UserDefaults.standard.set(output, forKey: Self.outputKey); applyOutput() }
    }

    private func applyOutput() {
        if let p = player { cinefs_player_set_output(p, UInt32(output)) }
    }

    private func applyVolume() {
        if let p = player { cinefs_player_set_volume(p, muted ? 0 : Float(volume)) }
    }

    // MARK: Look (player adjustments, see LookPanel.swift)

    private static let showLookKey = "com.ozcancelik.cinefs.playerShowLook"
    @Published var showLook: Bool = UserDefaults.standard.bool(forKey: PlayerController.showLookKey) {
        didSet { UserDefaults.standard.set(showLook, forKey: Self.showLookKey) }
    }
    let look = LookModel()
    private var dngRefresh: DispatchWorkItem?

    private func loadLook() {
        guard let item else { return }
        var l = CineFsLook()
        var ak: Float = 0, at: Float = 0
        guard cinefs_clip_look_get(item.handle, clipIndex, &l, &ak, &at) != 0 else { return }
        look.batch(notify: false) {
            look.asShotKelvin = Double(ak)
            look.asShotTint = Double(at)
            look.exposure = Double(l.exposure_ev)
            look.wbAsShot = l.kelvin <= 0
            look.kelvin = l.kelvin > 0 ? Double(l.kelvin) : (ak > 0 ? Double(ak) : 5600)
            look.tint = l.kelvin > 0 ? Double(l.tint) : Double(at)
            look.contrast = Double(l.contrast)
            look.highlights = Double(l.highlights)
            look.shadows = Double(l.shadows)
            look.saturation = Double(l.saturation)
            look.vibrance = Double(l.vibrance)
            look.clarity = Double(l.clarity)
            look.highlightRecovery = l.highlight_recovery != 0
            look.applyToDNG = l.apply_to_dng != 0
        }
        look.onChange = { [weak self] in self?.pushLook() }
    }

    private func pushLook() {
        guard let item else { return }
        let custom = !look.wbAsShot && look.canSetKelvin
        var l = CineFsLook(
            exposure_ev: Float(look.exposure),
            kelvin: custom ? Float(look.kelvin) : 0,
            tint: Float(look.tint),
            contrast: Float(look.contrast),
            highlights: Float(look.highlights),
            shadows: Float(look.shadows),
            saturation: Float(look.saturation),
            vibrance: Float(look.vibrance),
            clarity: Float(look.clarity),
            highlight_recovery: look.highlightRecovery ? 1 : 0,
            apply_to_dng: look.applyToDNG ? 1 : 0)
        if cinefs_clip_look_set(item.handle, clipIndex, &l) != 0 {
            // Coalesce slider drags into one thumbnail refresh in the clip list.
            dngRefresh?.cancel()
            let idx = clipIndex
            let work = DispatchWorkItem { [weak item] in item?.lookChangedDNG(index: idx) }
            dngRefresh = work
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.4, execute: work)
        }
    }

    init(item: ActiveMountItem, clipIndex: Int, title: String, startFrame: Int = 0) {
        self.item = item
        self.clipIndex = clipIndex
        self.startFrame = startFrame
        self.title = title
    }

    /// True until the first decoded frame is on screen.
    @Published var loading = true
    /// Shown only when loading takes noticeably long, so quick opens don't flash a spinner.
    @Published var showSpinner = false
    private var attached = false
    private var closed = false

    /// Called while the window is being built. Opening a player is slow (GPU device, shader
    /// compilation, decoder threads, and a slow source drive for the first frame), so the work is
    /// split: `cinefs_player_prepare` runs on a background thread while the window is already on
    /// screen with its loading indicator, and only attaching to the view (fast) runs on the main
    /// thread.
    func attach(view: NSView) {
        guard !attached, let item else { return }
        attached = true
        // The main thread stays free now, so this timer fires on time; quick opens never see it.
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.15) { [weak self] in
            guard let self, self.loading, self.error == nil else { return }
            self.showSpinner = true
        }
        let handle = item.handle
        let index = clipIndex
        DispatchQueue.global(qos: .userInitiated).async { [weak self, weak view] in
            var err: UnsafeMutablePointer<CChar>? = nil
            let prepared = cinefs_player_prepare(handle, index, &err)
            DispatchQueue.main.async {
                guard let self else {
                    if let prepared { cinefs_player_prepared_free(prepared) }
                    if let err { cinefs_free_string(err) }
                    return
                }
                self.start(view: view, prepared: prepared, error: err)
            }
        }
    }

    private func finishLoading() {
        loading = false
        showSpinner = false
    }

    /// Main thread: attaches the prepared player to the view and starts playback.
    private func start(view: NSView?, prepared: OpaquePointer?, error err: UnsafeMutablePointer<CChar>?) {
        guard !closed, player == nil, let view, let item else {
            // The window closed while the player was being prepared.
            if let prepared { cinefs_player_prepared_free(prepared) }
            if let err { cinefs_free_string(err) }
            return
        }
        guard let prepared else {
            if let err {
                error = String(cString: err)
                cinefs_free_string(err)
            } else {
                error = "Could not start the GPU player."
            }
            finishLoading()
            return
        }
        var attachErr: UnsafeMutablePointer<CChar>? = nil
        let (w, h) = pendingSize
        player = cinefs_player_create_prepared(prepared, Unmanaged.passUnretained(view).toOpaque(), w, h, &attachErr)
        if player == nil {
            if let attachErr {
                error = String(cString: attachErr)
                cinefs_free_string(attachErr)
            } else {
                error = "Could not start the GPU player."
            }
            finishLoading()
            return
        }
        cinefs_player_set_loop(player, 1)
        applyOutput()
        loadLook()
        if startFrame > 0 { cinefs_player_seek(player, Double(startFrame)) }
        hasAudio = cinefs_player_has_audio(player) != 0
        sourceHasAudio = clipIndex < item.clips.count && item.clips[clipIndex].hasAudio
        applyVolume()
        cinefs_player_play(player)
        let t = Timer(timeInterval: 1.0 / 120.0, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self, let p = self.player else { return }
                _ = cinefs_player_tick(p)
                if self.loading, cinefs_player_has_picture(p) != 0 { self.finishLoading() }
            }
        }
        RunLoop.main.add(t, forMode: .common)
        timer = t
        let st = Timer(timeInterval: 1.0 / 15.0, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.refreshState() }
        }
        RunLoop.main.add(st, forMode: .common)
        statusTimer = st
        refreshState()
    }

    func resize(_ w: UInt32, _ h: UInt32) {
        pendingSize = (w, h)
        if let p = player { cinefs_player_resize(p, w, h) }
    }

    private func refreshState() {
        guard let p = player else { return }
        var pos = 0.0, f = 24.0
        var count: UInt64 = 1, drops: UInt64 = 0
        var isPlaying: UInt32 = 0
        cinefs_player_state(p, &pos, &count, &f, &isPlaying, &drops)
        position = pos
        frameCount = Int(count)
        fps = f
        playing = isPlaying != 0
        dropped = drops
        let audio = cinefs_player_has_audio(p) != 0
        if audio != hasAudio { hasAudio = audio }
        if let item {
            var r = CineFsClipFps()
            if cinefs_clip_fps_get(item.handle, clipIndex, &r) != 0,
               r.playback != clipFps.playback || r.choice != clipFps.choice || r.num != clipFps.num || r.capture != clipFps.capture {
                clipFps = r
            }
        }
    }

    func setPlaybackRate(tag: Int) {
        item?.setPlaybackRate(index: clipIndex, tag: tag)
        refreshState()
    }

    func toggle() { if let p = player { cinefs_player_toggle(p); refreshState() } }
    func seek(_ frame: Double) { if let p = player { cinefs_player_seek(p, frame); position = frame } }
    /// Pauses playback (before exporting the frame on screen).
    func pause() {
        guard let p = player else { return }
        cinefs_player_pause(p)
        refreshState()
    }
    func step(_ d: Int) {
        guard let p = player else { return }
        cinefs_player_pause(p)
        refreshState()
        seek(min(max(Double(Int(position.rounded()) + d), 0), Double(frameCount - 1)))
    }
    func setLoop(_ on: Bool) { looping = on; if let p = player { cinefs_player_set_loop(p, on ? 1 : 0) } }

    func handleKey(_ e: NSEvent) -> Bool {
        switch e.keyCode {
        case 49: toggle()                      // space
        case 123: step(e.modifierFlags.contains(.shift) ? -10 : -1)   // left
        case 124: step(e.modifierFlags.contains(.shift) ? 10 : 1)     // right
        case 115: seek(0)                      // home
        case 119: seek(Double(frameCount - 1)) // end
        case 37: setLoop(!looping)             // L
        case 46: if hasAudio { muted.toggle() } // M
        default: return false
        }
        return true
    }

    func timecode(_ frame: Double) -> String {
        let f = max(0, Int(frame.rounded()))
        let r = max(1, Int(fps.rounded()))
        let s = f / r
        return String(format: "%02d:%02d:%02d:%02d", s / 3600, (s / 60) % 60, s % 60, f % r)
    }

    /// Stops the timers and frees the GPU player (safe to call twice).
    func shutdown() {
        closed = true
        timer?.invalidate(); timer = nil
        statusTimer?.invalidate(); statusTimer = nil
        if let p = player {
            player = nil
            cinefs_player_destroy(p)
        }
    }
}

struct PlayerScreen: View {
    @ObservedObject var c: PlayerController

    var body: some View {
        HStack(spacing: 0) {
            transportAndVideo
            if c.showLook {
                Rectangle().fill(Color.black).frame(width: 1)
                LookPanel(look: c.look)
            }
        }
        .frame(minWidth: 640, minHeight: 400)
    }

    private var transportAndVideo: some View {
        VStack(spacing: 0) {
            ZStack {
                Color.black
                PlayerSurface(controller: c)
                if c.showSpinner {
                    ProgressView()
                        .controlSize(.large)
                        .colorScheme(.dark)
                        .allowsHitTesting(false)
                        .transition(.opacity)
                }
                if let err = c.error {
                    Text(err).foregroundStyle(.red).padding()
                }
            }
            HStack(spacing: 12) {
                Button { c.toggle() } label: {
                    Image(systemName: c.playing ? "pause.fill" : "play.fill").frame(width: 18)
                }
                .keyboardShortcut(.space, modifiers: [])
                .buttonStyle(.borderless)

                Slider(
                    value: Binding(get: { c.position }, set: { c.seek($0) }),
                    in: 0...Double(max(1, c.frameCount - 1))
                )

                Text(verbatim: "\(c.timecode(c.position))  \(Int(c.position.rounded()) + 1)/\(c.frameCount)")
                    .font(.system(size: 12, design: .monospaced))
                    .foregroundStyle(.secondary)
                FrameRateChip(fps: c.clipFps) { c.setPlaybackRate(tag: $0) }
                OutputChip(selection: $c.output)
                if c.dropped > 0 {
                    Text(verbatim: "dropped \(c.dropped)")
                        .font(.system(size: 12, design: .monospaced))
                        .foregroundStyle(.orange)
                        .help("Frames skipped because they were not decoded in time")
                }
                if c.hasAudio {
                    Button { c.muted.toggle() } label: {
                        Image(systemName: c.muted || c.volume == 0 ? "speaker.slash.fill" : "speaker.wave.2.fill")
                            .frame(width: 18)
                    }
                    .buttonStyle(.borderless)
                    .help("Mute (M)")
                    Slider(value: $c.volume, in: 0...1)
                        .frame(width: 70)
                        .disabled(c.muted)
                        .help("Volume")
                } else if c.sourceHasAudio && PlaybackRate.isConformed(c.clipFps) {
                    Image(systemName: "speaker.slash")
                        .frame(width: 18)
                        .foregroundStyle(.tertiary)
                        .help("Sound is off while the clip plays at a conformed frame rate")
                }
                Toggle(isOn: Binding(get: { c.looping }, set: { c.setLoop($0) })) {
                    Image(systemName: "repeat")
                }
                .toggleStyle(.button)
                .help("Loop (L)")
                StillExportButton(c: c)
                LookToggleButton(isOn: $c.showLook, look: c.look)
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .background(.bar)
        }
    }
}

/// Transport bar button that shows / hides the adjustments panel; amber while the clip has any.
struct LookToggleButton: View {
    @Binding var isOn: Bool
    @ObservedObject var look: LookModel
    var body: some View {
        Toggle(isOn: $isOn) {
            Image(systemName: "slider.horizontal.3")
                .foregroundStyle(look.isNeutral ? Color.primary : Color(red: 0.96, green: 0.62, blue: 0.04))
        }
        .toggleStyle(.button)
        .help("Adjustments")
    }
}

/// Owns the player windows so they can be closed when their mount goes away.
@MainActor
final class PlayerWindows: NSObject, NSWindowDelegate {
    static let shared = PlayerWindows()
    private var entries: [(window: NSWindow, controller: PlayerController, mountID: UUID, clipIndex: Int)] = []

    func open(item: ActiveMountItem, clipIndex: Int, title: String, startFrame: Int = 0) {
        if let existing = entries.first(where: { $0.mountID == item.id && $0.clipIndex == clipIndex }) {
            if existing.window.isMiniaturized { existing.window.deminiaturize(nil) }
            existing.window.makeKeyAndOrderFront(nil)
            return
        }
        let controller = PlayerController(item: item, clipIndex: clipIndex, title: title, startFrame: startFrame)
        let win = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1280, height: 760),
            styleMask: [.titled, .closable, .resizable, .miniaturizable],
            backing: .buffered, defer: false)
        win.title = title
        win.appearance = NSAppearance(named: .darkAqua) // neutral dark surround for judging the picture
        win.isReleasedWhenClosed = false
        win.contentView = NSHostingView(rootView: PlayerScreen(c: controller))
        win.delegate = self
        win.center()
        entries.append((win, controller, item.id, clipIndex))
        win.makeKeyAndOrderFront(nil)
    }

    func windowWillClose(_ notification: Notification) {
        guard let w = notification.object as? NSWindow,
              let i = entries.firstIndex(where: { $0.window === w }) else { return }
        entries[i].controller.shutdown()
        entries.remove(at: i)
    }

    func closeAll(mountID: UUID) {
        for e in entries where e.mountID == mountID { e.window.close() }
    }

    func closeEverything() {
        for e in entries { e.window.close() }
    }
}

// MARK: - Mount Manager

/// A mount that is still being indexed: one row per clip file with its state (same as Windows).
/// `@unchecked Sendable`: the mounting thread only passes it around; its state is read and
/// changed exclusively on the main thread.
final class PendingMount: ObservableObject, Identifiable, @unchecked Sendable {
    enum ClipState: Equatable {
        case waiting, loading, ready
        case failed(String)
    }

    struct Clip: Identifiable {
        let id: Int
        let name: String
        var state: ClipState
    }

    let id = UUID()
    let title: String
    @Published var clips: [Clip] = []
    /// All clips indexed; the volume itself is being mounted.
    @Published var attaching = false

    init(title: String) {
        self.title = title
    }

    var failedNames: [String] {
        clips.compactMap { if case .failed = $0.state { return $0.name } else { return nil } }
    }

    /// Applies one progress event from `cinefs_mount_with_progress` (main thread).
    func apply(event: UInt32, index: Int, total: Int, text: String) {
        switch event {
        case 0:
            if index == clips.count {
                clips.append(Clip(id: index, name: URL(fileURLWithPath: text).lastPathComponent, state: .waiting))
            }
        case 1, 2, 3:
            guard clips.indices.contains(index) else { return }
            clips[index].state = event == 1 ? .loading : (event == 2 ? .ready : .failed(text))
            if event != 1 && index == total - 1 { attaching = true }
        default:
            break
        }
    }
}

/// C callback for `cinefs_mount_with_progress`: forwards each event to its `PendingMount` on the
/// main thread. `ctx` is an unretained `PendingMount` kept alive by the mounting closure.
private let mountProgressCallback: CineFsMountProgressFn = { ctx, event, index, total, text in
    guard let ctx else { return }
    let pending = Unmanaged<PendingMount>.fromOpaque(ctx).takeUnretainedValue()
    let message = text.map { String(cString: $0) } ?? ""
    let i = Int(index), n = Int(total)
    DispatchQueue.main.async { pending.apply(event: event, index: i, total: n, text: message) }
}

@MainActor
final class MountManager: ObservableObject {
    static let shared = MountManager()

    private static let resolvePathDefaultsKey = "com.ozcancelik.cinefs.resolveAppPath"

    @Published var mounts: [ActiveMountItem] = []
    /// Mounts still being indexed (shown above `mounts` with per-clip progress).
    @Published var pending: [PendingMount] = []
    /// CinemaDNG exports, running and finished (shown above the mounts until closed).
    @Published var exports: [ExportTask] = []
    /// UserDefaults keys for the persisted preferences (defaults for clips mounted from now on).
    private enum Pref {
        static let mode = "com.ozcancelik.cinefs.payloadMode"
        static let cacheMB = "com.ozcancelik.cinefs.cacheSizeMB"
        static let autoReveal = "com.ozcancelik.cinefs.autoRevealInFinder"
        static let stretchBake = "com.ozcancelik.cinefs.stretchBake"
        static let stretchOverride = "com.ozcancelik.cinefs.stretchOverride"
        static let focusFix = "com.ozcancelik.cinefs.focusFix"
        static let dualIso = "com.ozcancelik.cinefs.dualIso"
        static let badPixels = "com.ozcancelik.cinefs.badPixels"
        static let stripes = "com.ozcancelik.cinefs.stripes"
        static let conformRule = "com.ozcancelik.cinefs.conformRule"
    }

    @Published var selectedMode: UInt32 = 0 { // 0 = Auto, 1 = Passthrough, 2 = NativePacked, 3 = Unpacked16
        didSet { UserDefaults.standard.set(Int(selectedMode), forKey: Pref.mode) }
    }
    @Published var cacheSizeMB: Int = 512 {
        didSet { UserDefaults.standard.set(cacheSizeMB, forKey: Pref.cacheMB) }
    }
    /// Off by default: the CineFS window already lists, previews and sends the clips to Resolve.
    @Published var autoRevealInFinder: Bool = false {
        didSet { UserDefaults.standard.set(autoRevealInFinder, forKey: Pref.autoReveal) }
    }
    @Published var isMounting: Bool = false
    @Published var isImportingToResolve: Bool = false
    @Published var statusMessage: String? = nil
    @Published var errorMessage: String? = nil
    @Published var resolveAppPath: String? = nil

    /// How anamorphic crop_rec stretch is delivered (applies to clips mounted from now on).
    @Published var stretchBake: Bool = true {
        didSet {
            cinefs_set_stretch_bake(stretchBake ? 1 : 0)
            UserDefaults.standard.set(stretchBake, forKey: Pref.stretchBake)
        }
    }
    /// 0 = Auto (from file), 1 = Off, 2 = horizontal ×3, 3 = vertical ×1.67, 4 = vertical ×3
    @Published var stretchOverride: Int = 0 {
        didSet {
            Self.applyStretchOverride(stretchOverride)
            UserDefaults.standard.set(stretchOverride, forKey: Pref.stretchOverride)
        }
    }

    private static func applyStretchOverride(_ choice: Int) {
        let f: Float
        switch choice {
        case 1: f = 1.0
        case 2: f = 1.0 / 3.0
        case 3: f = 5.0 / 3.0
        case 4: f = 3.0
        default: f = 0
        }
        cinefs_set_stretch_override(f)
    }

    /// Focus-pixel (PDAF) correction for Canon 100D/650D/700D/EOS M/EOS M2 clips mounted from now on.
    /// 0 = Off, 1 = Auto (bundled map first, clip-learned fallback), 2 = Map only.
    @Published var focusFixMode: Int = 1 {
        didSet {
            cinefs_set_focus_fix(UInt32(focusFixMode))
            UserDefaults.standard.set(focusFixMode, forKey: Pref.focusFix)
        }
    }

    /// Magic Lantern Dual ISO recovery for clips mounted from now on (0 = Off, 1 = Auto per-clip).
    @Published var dualIsoMode: Int = 1 {
        didSet {
            cinefs_set_dual_iso(UInt32(dualIsoMode))
            UserDefaults.standard.set(dualIsoMode, forKey: Pref.dualIso)
        }
    }

    /// Static hot/dead pixel repair for clips mounted from now on (0 = Off, 1 = Auto per-clip).
    @Published var badPixelsMode: Int = 1 {
        didSet {
            cinefs_set_bad_pixels(UInt32(badPixelsMode))
            UserDefaults.standard.set(badPixelsMode, forKey: Pref.badPixels)
        }
    }

    /// Canon 8-column vertical stripe correction for clips mounted from now on (0 = Off, 1 = Auto, 2 = Force).
    @Published var stripesMode: Int = 1 {
        didSet {
            cinefs_set_stripes(UInt32(stripesMode))
            UserDefaults.standard.set(stripesMode, forKey: Pref.stripes)
        }
    }

    /// High-frame-rate rule: clips recorded at 48 fps and up play and are delivered at this rate
    /// (0 = off, 1...n = `PlaybackRate.rates`). Applies to mounted clips straight away.
    @Published var conformRule: Int = 0 {
        didSet {
            Self.applyConformRule(conformRule)
            UserDefaults.standard.set(conformRule, forKey: Pref.conformRule)
            for m in mounts where cinefs_mount_refresh_conform(m.handle) > 0 {
                m.refreshFps()
            }
        }
    }

    private static func applyConformRule(_ rule: Int) {
        if rule >= 1 && rule <= PlaybackRate.rates.count {
            let r = PlaybackRate.rates[rule - 1]
            cinefs_set_conform_rule(r.num, r.den)
        } else {
            cinefs_set_conform_rule(0, 0)
        }
    }

    private var statsTimer: Timer?

    private init() {
        "CineFS".withCString { cinefs_log_init($0) }
        // Per-clip looks (player exposure / white balance) are remembered across launches.
        if let dir = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first {
            let file = dir.appendingPathComponent("CineFS", isDirectory: true).appendingPathComponent("looks.tsv")
            file.path.withCString { cinefs_set_look_store($0) }
        }

        // Restore the saved preferences (property observers do not run inside init, so the core
        // is configured explicitly below).
        let d = UserDefaults.standard
        if let v = d.object(forKey: Pref.mode) as? Int, (0...3).contains(v) { selectedMode = UInt32(v) }
        if let v = d.object(forKey: Pref.cacheMB) as? Int, v > 0 { cacheSizeMB = v }
        if let v = d.object(forKey: Pref.autoReveal) as? Bool { autoRevealInFinder = v }
        if let v = d.object(forKey: Pref.stretchBake) as? Bool { stretchBake = v }
        if let v = d.object(forKey: Pref.stretchOverride) as? Int, (0...4).contains(v) { stretchOverride = v }
        if let v = d.object(forKey: Pref.focusFix) as? Int, (0...2).contains(v) {
            focusFixMode = v
        } else if let b = d.object(forKey: Pref.focusFix) as? Bool {
            focusFixMode = b ? 1 : 0
        }
        if let v = d.object(forKey: Pref.dualIso) as? Int, (0...1).contains(v) {
            dualIsoMode = v
        }
        if let v = d.object(forKey: Pref.badPixels) as? Int, (0...1).contains(v) {
            badPixelsMode = v
        }
        if let v = d.object(forKey: Pref.stripes) as? Int, (0...2).contains(v) {
            stripesMode = v
        }
        if let v = d.object(forKey: Pref.conformRule) as? Int, (0...PlaybackRate.rates.count).contains(v) {
            conformRule = v
        }

        cinefs_set_stretch_bake(stretchBake ? 1 : 0)
        cinefs_set_focus_fix(UInt32(focusFixMode))
        cinefs_set_dual_iso(UInt32(dualIsoMode))
        cinefs_set_bad_pixels(UInt32(badPixelsMode))
        cinefs_set_stripes(UInt32(stripesMode))
        Self.applyStretchOverride(stretchOverride)
        Self.applyConformRule(conformRule)
        resolveAppPath = detectResolveAppPath()
        statsTimer = Timer.scheduledTimer(withTimeInterval: 1.0, repeats: true) { [weak self] _ in
            Task { @MainActor in
                self?.refreshAllStats()
            }
        }
    }

    var mountRootDirectory: URL {
        let home = FileManager.default.homeDirectoryForCurrentUser
        return home.appendingPathComponent("CineFS", isDirectory: true)
    }

    func refreshAllStats() {
        for item in mounts {
            item.refreshStats()
        }
    }

    // MARK: - DaVinci Resolve Discovery & Selection

    func detectResolveAppPath() -> String? {
        let fm = FileManager.default
        if let saved = UserDefaults.standard.string(forKey: Self.resolvePathDefaultsKey),
           fm.fileExists(atPath: saved) {
            return saved
        }
        if let bundleURL = NSWorkspace.shared.urlForApplication(withBundleIdentifier: "com.blackmagic-design.DaVinciResolve"),
           fm.fileExists(atPath: bundleURL.path) {
            UserDefaults.standard.set(bundleURL.path, forKey: Self.resolvePathDefaultsKey)
            return bundleURL.path
        }
        let standardCandidates = [
            "/Applications/DaVinci Resolve/DaVinci Resolve.app",
            "/Applications/DaVinci Resolve.app"
        ]
        for candidate in standardCandidates where fm.fileExists(atPath: candidate) {
            UserDefaults.standard.set(candidate, forKey: Self.resolvePathDefaultsKey)
            return candidate
        }
        return nil
    }

    @discardableResult
    func promptChooseResolveApp() -> URL? {
        let panel = NSOpenPanel()
        panel.title = "Locate DaVinci Resolve.app"
        panel.message = "Select your DaVinci Resolve application bundle so CineFS can import clips directly into your Media Pool."
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        panel.allowedContentTypes = [.application]
        panel.directoryURL = URL(fileURLWithPath: "/Applications")
        NSApp.activate(ignoringOtherApps: true)
        if panel.runModal() == .OK, let url = panel.url {
            UserDefaults.standard.set(url.path, forKey: Self.resolvePathDefaultsKey)
            resolveAppPath = url.path
            statusMessage = "DaVinci Resolve path set to \(url.lastPathComponent)"
            return url
        }
        return nil
    }

    func ensureResolveAppURL() -> URL? {
        if let existing = detectResolveAppPath() {
            resolveAppPath = existing
            return URL(fileURLWithPath: existing)
        }
        return promptChooseResolveApp()
    }

    // MARK: - Mount & Unmount

    func mountSource(url: URL) {
        mountSources(urls: [url])
    }

    /// Mounts one OR MANY files/folders into a SINGLE virtual volume.
    func mountSources(urls: [URL]) {
        guard !urls.isEmpty else { return }
        let sourcePaths = urls.map { $0.path }
        if urls.count == 1,
           let existing = mounts.first(where: { $0.summary.sourcePaths.contains(sourcePaths[0]) }) {
            revealInFinder(path: existing.summary.mountPoint)
            return
        }

        let baseName = urls.count == 1
            ? urls[0].deletingPathExtension().lastPathComponent
            : "\(urls[0].deletingPathExtension().lastPathComponent)_+\(urls.count - 1)"
        let rootDir = mountRootDirectory
        try? FileManager.default.createDirectory(at: rootDir, withIntermediateDirectories: true)

        var targetMountURL = rootDir.appendingPathComponent(baseName, isDirectory: true)
        var suffix = 2
        while mounts.contains(where: { $0.summary.mountPoint == targetMountURL.path }) {
            targetMountURL = rootDir.appendingPathComponent("\(baseName)_\(suffix)", isDirectory: true)
            suffix += 1
        }

        let mountPointPath = targetMountURL.path
        let mode = selectedMode
        let cacheMB = cacheSizeMB
        let shouldReveal = autoRevealInFinder

        isMounting = true
        errorMessage = nil

        let pendingItem = PendingMount(
            title: urls.count == 1 ? urls[0].lastPathComponent : "\(urls.count) items"
        )
        pending.insert(pendingItem, at: 0)

        DispatchQueue.global(qos: .userInitiated).async {
            var errPtr: UnsafeMutablePointer<CChar>? = nil
            let progressCtx = Unmanaged.passUnretained(pendingItem).toOpaque()
            let rawHandle = sourcePaths.joined(separator: "\n").withCString { srcCStr in
                mountPointPath.withCString { mpCStr in
                    cinefs_mount_with_progress(srcCStr, mpCStr, mode, cacheMB, &errPtr, mountProgressCallback, progressCtx)
                }
            }
            // Runs after the progress events already queued on the main thread.
            DispatchQueue.main.async {
                self.pending.removeAll { $0.id == pendingItem.id }
            }

            guard let handle = rawHandle else {
                var errMsg = "Failed to mount \(urls[0].lastPathComponent)"
                if let errPtr = errPtr {
                    errMsg = String(cString: errPtr)
                    cinefs_free_string(errPtr)
                }
                cineLog("ERROR", "mount failed: \(errMsg)")
                DispatchQueue.main.async {
                    self.isMounting = false
                    self.errorMessage = errMsg
                }
                return
            }

            var parsedSummary: MountSummaryPayload? = nil
            if let jsonCStr = cinefs_mount_summary_json(handle) {
                let jsonString = String(cString: jsonCStr)
                if let data = jsonString.data(using: .utf8) {
                    parsedSummary = try? JSONDecoder().decode(MountSummaryPayload.self, from: data)
                }
            }

            guard let summary = parsedSummary else {
                cinefs_unmount(handle)
                DispatchQueue.main.async {
                    self.isMounting = false
                    self.errorMessage = "Failed to parse mount summary JSON."
                }
                return
            }

            DispatchQueue.main.async {
                let item = ActiveMountItem(handle: handle, summary: summary)
                self.mounts.insert(item, at: 0)
                self.isMounting = false
                let failed = pendingItem.failedNames
                self.statusMessage = "Mounted \(summary.clips.count) clip(s) at \(summary.mountPoint)"
                    + (failed.isEmpty ? "" : " — \(failed.count) file(s) could not be opened: \(failed.joined(separator: ", "))")
                cineLog("INFO", "UI: mounted \(summary.clips.count) clip(s) at \(summary.mountPoint)")
                if shouldReveal {
                    self.revealInFinder(path: summary.mountPoint)
                }
            }
        }
    }

    func unmount(item: ActiveMountItem) {
        guard let idx = mounts.firstIndex(where: { $0.id == item.id }) else { return }
        PlayerWindows.shared.closeAll(mountID: item.id)
        item.closeThumbnails()
        mounts.remove(at: idx)
        let handleAddr = Int(bitPattern: item.handle)
        let mp = item.summary.mountPoint
        DispatchQueue.global(qos: .userInitiated).async {
            if let ptr = OpaquePointer(bitPattern: handleAddr) {
                cinefs_unmount(ptr)
            }
            try? FileManager.default.removeItem(atPath: mp)
        }
    }

    func unmountAllSync() {
        let active = mounts
        mounts.removeAll()
        PlayerWindows.shared.closeEverything()
        for item in active {
            item.closeThumbnails()
            cinefs_unmount(item.handle)
            try? FileManager.default.removeItem(atPath: item.summary.mountPoint)
        }
    }

    func revealInFinder(path: String) {
        NSWorkspace.shared.selectFile(nil, inFileViewerRootedAtPath: path)
    }

    /// Sends all clips in `item` (or a single clip folder) directly into DaVinci Resolve's Media Pool via `fuscript`.
    func sendToResolve(item: ActiveMountItem, specificClipFolder: String? = nil) {
        guard let resolveURL = ensureResolveAppURL() else {
            return
        }

        let clipPaths: [String]
        if let folder = specificClipFolder {
            clipPaths = [(item.summary.mountPoint as NSString).appendingPathComponent(folder)]
        } else {
            clipPaths = item.summary.clips.map {
                (item.summary.mountPoint as NSString).appendingPathComponent($0.folderName)
            }
        }

        if clipPaths.isEmpty {
            return
        }

        isImportingToResolve = true
        errorMessage = nil
        statusMessage = "Importing \(clipPaths.count) clip(s) into DaVinci Resolve Media Pool..."

        // Bring DaVinci Resolve to front (or launch it if not running)
        let config = NSWorkspace.OpenConfiguration()
        config.activates = true
        NSWorkspace.shared.openApplication(at: resolveURL, configuration: config) { _, _ in }

        let fuscriptURL = resolveURL.appendingPathComponent("Contents/Libraries/Fusion/fuscript")
        // Pixel aspect ratio (pixel width / height) for clips that need an anamorphic stretch
        let parSpec = item.clips
            .filter { abs($0.stretch - 1.0) > 0.01 && !$0.stretchBaked }
            .map { "\($0.folderName)\t\($0.stretchAxis == "horizontal" ? $0.stretch : 1.0 / $0.stretch)" }
            .joined(separator: "\n")
        let mountPoint = item.summary.mountPoint

        DispatchQueue.global(qos: .userInitiated).async {
            guard FileManager.default.isExecutableFile(atPath: fuscriptURL.path) else {
                DispatchQueue.main.async {
                    self.isImportingToResolve = false
                    self.revealInFinder(path: mountPoint)
                    self.statusMessage = "Opened DaVinci Resolve and revealed folder in Finder."
                }
                return
            }

            let outcome: ResolveResultPayload = clipPaths.joined(separator: "\n").withCString { clipsC in
                parSpec.withCString { parC in
                fuscriptURL.path.withCString { fuscriptC in
                    guard let raw = cinefs_resolve_import(fuscriptC, clipsC, parC, 45) else {
                        return ResolveResultPayload(status: "failed", count: 0, message: "no response from core")
                    }
                    defer { cinefs_free_string(raw) }
                    let data = Data(String(cString: raw).utf8)
                    return (try? JSONDecoder().decode(ResolveResultPayload.self, from: data))
                        ?? ResolveResultPayload(status: "failed", count: 0, message: "unreadable core response")
                }
                }
            }

            DispatchQueue.main.async {
                self.isImportingToResolve = false
                switch outcome.status {
                case "imported":
                    if let folder = specificClipFolder {
                        item.markResolveImported(folder: folder)
                    } else {
                        item.markAllResolveImported()
                    }
                    if let total = outcome.parTotal, total > 0 {
                        let applied = outcome.parApplied ?? 0
                        if applied == total {
                            self.statusMessage = "✓ Imported \(outcome.count) clip(s); pixel aspect ratio set on \(applied) stretched clip(s)"
                        } else {
                            self.errorMessage = "Imported \(outcome.count) clip(s), but Resolve refused the pixel aspect change on \(total - applied) of \(total) stretched clip(s). See ~/Library/Logs/CineFS/cinefs.log"
                        }
                    } else {
                        self.statusMessage = "✓ Imported \(outcome.count) CinemaDNG clip(s) into DaVinci Resolve Media Pool"
                    }
                case "imported_nothing":
                    self.revealInFinder(path: mountPoint)
                    self.errorMessage = "Resolve imported 0 items (it could not read the virtual folder, or the clips are already in the Media Pool). Revealed in Finder."
                case "no_project":
                    self.revealInFinder(path: mountPoint)
                    self.errorMessage = "Please open a project in DaVinci Resolve first, then click Resolve again (or drag from Finder)."
                case "no_resolve":
                    self.revealInFinder(path: mountPoint)
                    self.errorMessage = "Cannot reach DaVinci Resolve. Start it and enable Preferences > System > General > External scripting using: Local (Studio only). Revealed in Finder."
                default:
                    self.revealInFinder(path: mountPoint)
                    self.errorMessage = "Resolve import failed: \(outcome.message). Revealed in Finder."
                }
                cineLog("INFO", "UI: Resolve import -> \(outcome.status) (\(outcome.count)) \(outcome.message)")
            }
        }
    }

    func promptAddDialog() {
        let panel = NSOpenPanel()
        panel.title = "Select .MLV / .mcraw / .braw Clip(s) or Folder"
        panel.canChooseFiles = true
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = true
        panel.allowedContentTypes = [.folder, .item]
        NSApp.activate(ignoringOtherApps: true)
        if panel.runModal() == .OK {
            mountSources(urls: panel.urls)
        }
    }
}

// MARK: - App Delegate

final class AppDelegate: NSObject, NSApplicationDelegate {
    func application(_ application: NSApplication, open urls: [URL]) {
        Task { @MainActor in
            MountManager.shared.mountSources(urls: urls)
        }
    }

    func applicationWillTerminate(_ notification: Notification) {
        MainActor.assumeIsolated {
            MountManager.shared.unmountAllSync()
        }
    }
}

// MARK: - Views

struct MainMountWindowView: View {
    @ObservedObject var manager = MountManager.shared
    @State private var isDropTargeted = false

    var body: some View {
        VStack(spacing: 0) {
            // Header Bar
            HStack(spacing: 12) {
                Image(nsImage: NSApp.applicationIconImage)
                    .resizable()
                    .interpolation(.high)
                    .frame(width: 32, height: 32)

                VStack(alignment: .leading, spacing: 2) {
                    Text("CineFS")
                        .font(.system(size: 17, weight: .semibold))
                    Text("Virtual CinemaDNG for .MLV, .mcraw and .braw")
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                }

                Spacer()

                Picker("Mode", selection: $manager.selectedMode) {
                    Text("Auto (Fastest)").tag(UInt32(0))
                    Text("LJ92 Passthrough").tag(UInt32(1))
                    Text("Native Bit-Depth").tag(UInt32(2))
                    Text("Unpacked 16-bit").tag(UInt32(3))
                }
                .pickerStyle(.menu)
                .frame(width: 195)

                Button {
                    manager.promptAddDialog()
                } label: {
                    Label("Add Clip / Folder...", systemImage: "plus.circle.fill")
                }
                .buttonStyle(.borderedProminent)
                .tint(.orange)
            }
            .padding(16)
            .background(Color(nsColor: .windowBackgroundColor))

            Divider()

            if let err = manager.errorMessage {
                HStack {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .foregroundStyle(.red)
                    Text(err)
                        .font(.system(size: 12))
                    Spacer()
                    Button("Dismiss") {
                        manager.errorMessage = nil
                    }
                    .buttonStyle(.borderless)
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 8)
                .background(Color.red.opacity(0.10))
            } else if let status = manager.statusMessage {
                HStack {
                    if manager.isImportingToResolve {
                        ProgressView()
                            .controlSize(.small)
                    } else {
                        Image(systemName: "checkmark.circle")
                            .foregroundStyle(.secondary)
                    }
                    Text(status)
                        .font(.system(size: 12))
                    Spacer()
                    Button("Dismiss") {
                        manager.statusMessage = nil
                    }
                    .buttonStyle(.borderless)
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 6)
                .background(Color.primary.opacity(0.04))
            }

            // Drop Zone + Mount List
            ZStack {
                if manager.mounts.isEmpty && manager.pending.isEmpty && manager.exports.isEmpty {
                    VStack(spacing: 14) {
                        Image(systemName: "arrow.down.doc.fill")
                            .font(.system(size: 42))
                            .foregroundStyle(isDropTargeted ? .orange : .secondary)

                        Text("Drop .MLV / .mcraw / .braw Clips or Folders Here")
                            .font(.system(size: 16, weight: .semibold))

                        Text("Instantly mounts virtual CinemaDNG folders + Broadcast WAV under ~/CineFS\nwith zero disk duplication, zero-decode LJ92 passthrough, and no kernel extensions.")
                            .font(.system(size: 12))
                            .foregroundStyle(.secondary)
                            .multilineTextAlignment(.center)
                            .frame(maxWidth: 460)

                        Button("Browse Files or Folders...") {
                            manager.promptAddDialog()
                        }
                        .buttonStyle(.bordered)
                        .padding(.top, 4)
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .padding(24)
                } else {
                    ScrollView {
                        LazyVStack(spacing: 12) {
                            ForEach(manager.exports) { t in
                                ExportCardView(task: t)
                            }
                            ForEach(manager.pending) { p in
                                PendingMountCardView(pending: p)
                            }
                            ForEach(manager.mounts) { item in
                                MountCardView(item: item)
                            }
                        }
                        .padding(16)
                    }
                }
            }
            .background(
                RoundedRectangle(cornerRadius: 10)
                    .strokeBorder(
                        isDropTargeted ? Color.orange : Color.clear,
                        style: StrokeStyle(lineWidth: 2, dash: [6])
                    )
                    .padding(8)
            )
            .onDrop(of: [.fileURL], isTargeted: $isDropTargeted) { providers in
                handleDrop(providers: providers)
            }

            Divider()

            // Footer Bar (2-row pro layout: labeled RAW controls on top, app status & actions below)
            VStack(spacing: 8) {
                HStack(alignment: .bottom, spacing: 12) {
                    footerControl("STRETCH", width: 132) {
                        Picker("Stretch", selection: $manager.stretchBake) {
                            Text("Baked into DNG").tag(true)
                            Text("Metadata only").tag(false)
                        }
                        .labelsHidden()
                        .pickerStyle(.menu)
                        .controlSize(.small)
                    }
                    .help("Anamorphic crop_rec clips: bake the stretch into the DNG pixels (works in every app, ~3× data for 3x1) or only write the DefaultScale tag (fast). Applies to the next mount.")

                    footerControl("OVERRIDE", width: 112) {
                        Picker("Override", selection: $manager.stretchOverride) {
                            Text("Auto").tag(0)
                            Text("Off").tag(1)
                            Text("Horizontal ×3").tag(2)
                            Text("Vertical ×1.67").tag(3)
                            Text("Vertical ×3").tag(4)
                        }
                        .labelsHidden()
                        .pickerStyle(.menu)
                        .controlSize(.small)
                    }
                    .help("Force the stretch if the file's RAWC block is missing or wrong. Applies to the next mount.")

                    footerControl("FOCUS", width: 78) {
                        Picker("Focus pixels", selection: $manager.focusFixMode) {
                            Text("Auto").tag(1)
                            Text("Map").tag(2)
                            Text("Off").tag(0)
                        }
                        .labelsHidden()
                        .pickerStyle(.menu)
                        .controlSize(.small)
                    }
                    .help("Canon 100D / 650D / 700D / EOS M / EOS M2: remove PDAF dots. Auto uses bundled Magic Lantern focus maps first and falls back to learning the pattern from the clip; Map uses bundled maps only. Applies to the next mount.")

                    footerControl("DUAL ISO", width: 78) {
                        Picker("Dual ISO", selection: $manager.dualIsoMode) {
                            Text("Auto").tag(1)
                            Text("Off").tag(0)
                        }
                        .labelsHidden()
                        .pickerStyle(.menu)
                        .controlSize(.small)
                    }
                    .help("Magic Lantern Dual ISO: automatically detect and recover Dual ISO clips per clip into 16-bit linear DNGs (normal single-ISO clips are untouched). Applies to the next mount.")

                    footerControl("HOT PX", width: 78) {
                        Picker("Hot pixels", selection: $manager.badPixelsMode) {
                            Text("Auto").tag(1)
                            Text("Off").tag(0)
                        }
                        .labelsHidden()
                        .pickerStyle(.menu)
                        .controlSize(.small)
                    }
                    .help("Automatically detect and repair static hot and dead sensor pixels per clip. Clean clips keep zero-decode LJ92 passthrough. Applies to the next mount.")

                    footerControl("STRIPES", width: 82) {
                        Picker("Vertical stripes", selection: $manager.stripesMode) {
                            Text("Auto").tag(1)
                            Text("Force").tag(2)
                            Text("Off").tag(0)
                        }
                        .labelsHidden()
                        .pickerStyle(.menu)
                        .controlSize(.small)
                    }
                    .help("Canon 8-column ADC vertical stripe correction: Auto removes visible stripes while keeping LJ92 passthrough on clean clips; Force always applies calibrated 16-phase correction. Applies to the next mount.")

                    footerControl("HFR → SLOW-MO", width: 92) {
                        Picker("High frame rate clips", selection: $manager.conformRule) {
                            Text("Off").tag(0)
                            ForEach(Array(PlaybackRate.rates.enumerated()), id: \.offset) { i, r in
                                Text("\(r.label) fps").tag(i + 1)
                            }
                        }
                        .labelsHidden()
                        .pickerStyle(.menu)
                        .controlSize(.small)
                    }
                    .help("Clips recorded at 48 fps and up play, and import into Resolve, at this frame rate as slow motion (their DNG FrameRate is rewritten, their audio hidden). A clip's own choice in the player wins. Applies immediately, also to mounted clips.")

                    Spacer()

                    Text("Applies to next mount")
                        .font(.system(size: 10))
                        .foregroundStyle(.tertiary)
                        .padding(.bottom, 3)
                }

                Divider().opacity(0.5)

                HStack(spacing: 12) {
                    Toggle("Open in Finder on mount", isOn: $manager.autoRevealInFinder)
                        .toggleStyle(.checkbox)
                        .font(.system(size: 11.5))

                    Button {
                        manager.promptChooseResolveApp()
                    } label: {
                        HStack(spacing: 4) {
                            Image(systemName: "gearshape")
                            Text(manager.resolveAppPath != nil ? "Resolve: Found" : "Locate Resolve.app...")
                        }
                        .font(.system(size: 11))
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                    .help(manager.resolveAppPath ?? "Select DaVinci Resolve.app location")

                    Spacer()

                    if manager.isMounting {
                        ProgressView()
                            .controlSize(.small)
                        Text("Indexing & mounting...")
                            .font(.system(size: 11.5))
                            .foregroundStyle(.secondary)
                    } else {
                        Text(verbatim: "\(manager.mounts.count) active mount\(manager.mounts.count == 1 ? "" : "s") • ~/CineFS")
                            .font(.system(size: 11))
                            .foregroundStyle(.secondary)
                    }

                    if !manager.mounts.isEmpty {
                        Button("Unmount All") {
                            manager.unmountAllSync()
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                    }
                }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 9)
            .background(Color(nsColor: .windowBackgroundColor))
        }
        .frame(minWidth: 700, minHeight: 460)
    }

    @ViewBuilder
    private func footerControl<Content: View>(_ label: String, width: CGFloat, @ViewBuilder content: () -> Content) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(label)
                .font(.system(size: 9.5, weight: .semibold))
                .foregroundStyle(.secondary)
                .padding(.leading, 2)
            content()
                .frame(width: width, alignment: .leading)
        }
    }

    private func handleDrop(providers: [NSItemProvider]) -> Bool {
        let fileProviders = providers.filter { $0.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier) }
        guard !fileProviders.isEmpty else { return false }
        let group = DispatchGroup()
        let lock = NSLock()
        var urls: [URL] = []
        for provider in fileProviders {
            group.enter()
            provider.loadItem(forTypeIdentifier: UTType.fileURL.identifier, options: nil) { item, _ in
                if let data = item as? Data,
                   let url = URL(dataRepresentation: data, relativeTo: nil) {
                    lock.lock(); urls.append(url); lock.unlock()
                }
                group.leave()
            }
        }
        group.notify(queue: .main) {
            // One volume for the whole drop (stable order).
            let sorted = urls.sorted { $0.path < $1.path }
            Task { @MainActor in manager.mountSources(urls: sorted) }
        }
        return true
    }
}

/// Aligned clip table: one row per clip, fixed numeric columns, flexible (middle-truncated) name column.
/// Preview slot: shows the clip's middle frame; moving the mouse across it scrubs through the clip.
struct ClipThumbView: View {
    let item: ActiveMountItem
    let index: Int
    let frameCount: Int
    let title: String
    let revision: Int
    @State private var image: NSImage?
    @State private var failed = false
    @State private var scrubImage: NSImage?
    @State private var hoverFrac: CGFloat? = nil
    @State private var lastBucket = -1

    private let slotW: CGFloat = 96
    private let slotH: CGFloat = 54

    var body: some View {
        ZStack(alignment: .bottomLeading) {
            RoundedRectangle(cornerRadius: 3).fill(Color.black.opacity(0.35))
            if let shown = scrubImage ?? image {
                Image(nsImage: shown)
                    .resizable()
                    .aspectRatio(contentMode: .fit)
                    .frame(width: slotW, height: slotH)
            } else if failed {
                Image(systemName: "film").foregroundStyle(.tertiary).frame(width: slotW, height: slotH)
            } else {
                ProgressView().controlSize(.mini).frame(width: slotW, height: slotH)
            }
            if hoverFrac != nil {
                // Small translucent play badge: says "click to play" without hiding the frame.
                Image(systemName: "play.fill")
                    .font(.system(size: 9, weight: .bold))
                    .foregroundStyle(.white.opacity(0.92))
                    .offset(x: 1)
                    .frame(width: 22, height: 22)
                    .background(Circle().fill(Color.black.opacity(0.5)))
                    .frame(width: slotW, height: slotH)
                    .allowsHitTesting(false)
            }
            if let f = hoverFrac {
                Rectangle()
                    .fill(Color.accentColor)
                    .frame(width: max(2, slotW * f), height: 2)
            }
        }
        .frame(width: slotW, height: slotH)
        .clipShape(RoundedRectangle(cornerRadius: 3))
        .contentShape(Rectangle())
        .onTapGesture {
            PlayerWindows.shared.open(item: item, clipIndex: index, title: title)
        }
        .onContinuousHover { phase in
            switch phase {
            case .active(let p):
                let f = min(max(p.x / slotW, 0), 1)
                hoverFrac = f
                scrub(to: f)
            case .ended:
                hoverFrac = nil
                lastBucket = -1
                _ = item.nextScrubToken() // drop pending requests
                scrubImage = nil
            }
        }
        .task(id: "\(index)-\(revision)") {
            let it = item
            let i = index
            let img = await Task.detached(priority: .utility) { it.thumbnail(index: i) }.value
            if let img {
                image = img
                failed = false
            } else if image == nil {
                failed = true
            }
        }
        .help("Preview — move the mouse across it to scrub, click to play (Rec.709, as-shot white balance; not a graded render)")
    }

    private func scrub(to f: CGFloat) {
        let n = max(1, min(frameCount, ActiveMountItem.scrubBuckets))
        let bucket = min(n - 1, Int(f * CGFloat(n)))
        if bucket == lastBucket { return }
        lastBucket = bucket
        if let cached = item.cachedScrub(clip: index, bucket: bucket) {
            scrubImage = cached
            return
        }
        let token = item.nextScrubToken()
        let it = item, i = index, fc = frameCount
        Task.detached(priority: .userInitiated) {
            let img = it.scrubImage(clip: i, bucket: bucket, frameCount: fc, token: token)
            await MainActor.run {
                if let img, lastBucket == bucket { scrubImage = img }
            }
        }
    }
}

struct ClipTableView: View {
    @ObservedObject var item: ActiveMountItem
    @ObservedObject var manager = MountManager.shared

    private func clipPath(_ folder: String) -> String {
        (item.summary.mountPoint as NSString).appendingPathComponent(folder)
    }

    private func stretchText(_ v: Double) -> String {
        v == v.rounded() ? "×\(Int(v))" : String(format: "×%.2f", v)
    }

    private func header(_ text: String, _ alignment: Alignment = .trailing) -> some View {
        Text(text.uppercased())
            .font(.system(size: 10, weight: .semibold))
            .foregroundStyle(.tertiary)
            .frame(maxWidth: .infinity, alignment: alignment)
    }

    var body: some View {
        Grid(alignment: .center, horizontalSpacing: 14, verticalSpacing: 0) {
            GridRow {
                Color.clear.frame(width: 96, height: 1)
                header("Clip", .leading).gridColumnAlignment(.leading)
                header("Resolution").frame(width: 84)
                header("Bit").frame(width: 34)
                header("FPS").frame(width: 104)
                header("Frames").frame(width: 52)
                header("Stretch").frame(width: 56)
                header("Audio", .center).frame(width: 40)
                header("Mode", .leading).frame(width: 118)
                Color.clear.frame(width: 24, height: 1)
            }
            .padding(.bottom, 6)

            Divider().gridCellColumns(10)

            ForEach(Array(item.clips.enumerated()), id: \.element.id) { idx, clip in
                GridRow {
                    ClipThumbView(
                        item: item,
                        index: idx,
                        frameCount: clip.frameCount,
                        title: clip.folderName,
                        revision: item.clipRevisions[idx] ?? 0
                    )

                    // Clicking the name opens the clip folder (same as Windows).
                    Button {
                        manager.revealInFinder(path: clipPath(clip.folderName))
                    } label: {
                        Text(clip.folderName)
                            .font(.system(size: 12, design: .monospaced))
                            .lineLimit(1)
                            .truncationMode(.middle)
                            .frame(minWidth: 140, maxWidth: .infinity, alignment: .leading)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .help("\(clip.folderName) — click to show the clip folder in Finder")

                    VStack(alignment: .trailing, spacing: 1) {
                        Text(verbatim: "\(clip.width)×\(clip.height)")
                        if let aw = clip.altWidth, let ah = clip.altHeight, aw > 0, ah > 0 {
                            Text(verbatim: clip.altIsSource == true ? "from \(aw)×\(ah)" : "→ \(aw)×\(ah)")
                                .font(.system(size: 10))
                                .foregroundStyle(.tertiary)
                                .help(clip.altIsSource == true
                                    ? "Recorded at \(aw)×\(ah); the stretch is baked into the DNG pixels"
                                    : "DNG pixels are \(clip.width)×\(clip.height); apps that honour DefaultScale show \(aw)×\(ah)")
                        }
                    }
                    .lineLimit(1)
                    .frame(width: 84, alignment: .trailing)
                    Text(verbatim: "\(clip.bitsPerPixel)")
                        .frame(width: 34, alignment: .trailing)
                        .help("Black level \(clip.blackLevel) · White level \(clip.whiteLevel) — " + (clip.levelSource == "fallback" ? "file values were invalid, corrected" : "from the MLV file"))
                    Group {
                        if let f = item.fps[idx] {
                            Menu {
                                PlaybackRateMenuItems(fps: f) { item.setPlaybackRate(index: idx, tag: $0) }
                            } label: {
                                FrameRateText(fps: f, plain: .primary).contentShape(Rectangle())
                            }
                            .menuStyle(.button)
                            .buttonStyle(.plain)
                            .menuIndicator(.hidden)
                            .fixedSize()
                            .help(PlaybackRate.isConformed(f)
                                ? "Recorded at \(PlaybackRate.label(f.capture)) fps, delivered at \(PlaybackRate.label(f.playback)) fps (slow motion in Resolve, audio hidden). Click to change."
                                : "Recorded at \(PlaybackRate.label(f.capture)) fps. Click to change the playback frame rate.")
                        } else {
                            Text(String(format: "%.2f", clip.fps)).foregroundStyle(.secondary)
                        }
                    }
                    .frame(width: 104, alignment: .trailing)
                    Text(verbatim: "\(clip.frameCount)")
                        .frame(width: 52, alignment: .trailing)

                    Group {
                        if abs(clip.stretch - 1.0) > 0.01 {
                            Pill(text: stretchText(clip.stretch), tone: .accent)
                                .help("Anamorphic crop_rec (\(clip.stretchSource)): \(clip.stretchAxis) stretch \(stretchText(clip.stretch)) — " + (clip.stretchBaked ? "baked into the DNG pixels (square pixels in any app)" : "written to the DNG DefaultScale tag only (apps may ignore it)"))
                        } else {
                            Text("–").foregroundStyle(.tertiary)
                        }
                    }
                    .frame(width: 56, alignment: .trailing)

                    Group {
                        if clip.hasAudio && item.fps[idx].map(PlaybackRate.isConformed) == true {
                            Image(systemName: "waveform.slash").foregroundStyle(.tertiary)
                                .help("Audio is hidden while the clip is conformed to another frame rate")
                        } else if clip.hasAudio {
                            Image(systemName: "waveform").foregroundStyle(.secondary)
                        } else {
                            Text("–").foregroundStyle(.tertiary)
                        }
                    }
                    .frame(width: 40, alignment: .center)

                    let hasDiso = (clip.dualIsoEv ?? 0) > 0
                    let hotCount = clip.hotPixels ?? 0
                    let deadCount = clip.deadPixels ?? 0
                    let badCount = hotCount + deadCount
                    let stripePct = clip.stripeGainPct ?? 0
                    let hasStripes = stripePct > 0
                    let pillText: String = {
                        var tags: [String] = []
                        if clip.focusPixels > 0 { tags.append("FP") }
                        if badCount > 0 { tags.append("HP") }
                        if hasDiso { tags.append("DISO") }
                        if hasStripes { tags.append("VS") }
                        if !tags.isEmpty {
                            let base = (hasDiso || !clip.payloadMode.contains("Native")) ? "16-bit" : "Native"
                            return "\(base) + \(tags.joined(separator: " + "))"
                        }
                        if clip.payloadMode.contains("Passthrough") { return "LJ92 Passthrough" }
                        if clip.payloadMode.contains("Native") { return "Native Packed" }
                        return "16-bit Unpacked"
                    }()
                    let pillHelp: String = {
                        var parts: [String] = []
                        if hasDiso, let ev = clip.dualIsoEv {
                            parts.append(String(format: "Dual ISO recovered (+%.1f EV, 16-bit linear)", ev))
                        }
                        if clip.focusPixels > 0 {
                            parts.append("Focus pixels corrected: \(clip.focusPixels) px/frame (\(clip.focusSource == "map" ? "from Magic Lantern focus map" : "learned from the clip"))")
                        }
                        if badCount > 0 {
                            parts.append("Hot/dead pixels repaired: \(hotCount) hot, \(deadCount) dead")
                        }
                        if hasStripes {
                            parts.append(String(format: "Vertical stripes corrected (max %.2f%%)", stripePct))
                        }
                        return parts.isEmpty ? "DNG payload mode" : parts.joined(separator: " · ") + ". Pixels are rewritten, so LJ92 passthrough is not used."
                    }()
                    ClipSettingsPill(
                        item: item,
                        clipIndex: idx,
                        clip: clip,
                        pillText: pillText,
                        pillHelp: pillHelp,
                        tone: clip.payloadMode.contains("Passthrough") ? .good : .neutral
                    )
                    .frame(width: 136, alignment: .leading)

                    let curRev = item.clipRevisions[idx] ?? 0
                    let importedRev = item.resolveImportedRev[clip.folderName]
                    let isImported = importedRev != nil
                    let needsReimport = importedRev.map { $0 != curRev } ?? false
                    Button {
                        manager.sendToResolve(item: item, specificClipFolder: clip.folderName)
                    } label: {
                        if needsReimport {
                            Image(systemName: "arrow.clockwise.circle.fill")
                                .foregroundStyle(Color(red: 0.91, green: 0.66, blue: 0.20))
                        } else if isImported {
                            Image(systemName: "checkmark.circle.fill")
                                .foregroundStyle(Color(red: 0.30, green: 0.72, blue: 0.52))
                        } else {
                            Image(systemName: "plus.rectangle.on.folder")
                        }
                    }
                    .buttonStyle(.borderless)
                    .help(
                        needsReimport
                            ? "RAW settings changed after sending to DaVinci Resolve — click to re-import"
                            : isImported
                                ? "Sent to DaVinci Resolve in this session (click to send again)"
                                : "Import only this clip into DaVinci Resolve Media Pool"
                    )
                    .disabled(manager.isImportingToResolve)
                    .frame(width: 24)
                }
                .font(.system(size: 12))
                .monospacedDigit()
                .padding(.vertical, 5)
                .background(idx % 2 == 1 ? Color.primary.opacity(0.03) : Color.clear)
                .contextMenu {
                    // Keyboard / VoiceOver path to what the preview click does.
                    Button("Play") {
                        PlayerWindows.shared.open(item: item, clipIndex: idx, title: clip.folderName)
                    }
                    Button("Import to DaVinci Resolve") {
                        manager.sendToResolve(item: item, specificClipFolder: clip.folderName)
                    }
                    .disabled(manager.isImportingToResolve)
                    Button("Show in Finder") {
                        manager.revealInFinder(path: clipPath(clip.folderName))
                    }
                    Button("Export as CinemaDNG…") {
                        manager.exportClips(item: item, indices: [idx])
                    }
                    if let f = item.fps[idx] {
                        Menu("Playback Frame Rate") {
                            PlaybackRateMenuItems(fps: f) { item.setPlaybackRate(index: idx, tag: $0) }
                        }
                    }
                }

                if idx < item.summary.clips.count - 1 {
                    Divider().opacity(0.4).gridCellColumns(10)
                }
            }
        }
    }
}

struct MountCardView: View {
    @ObservedObject var item: ActiveMountItem
    @ObservedObject var manager = MountManager.shared

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Image(systemName: "externaldrive.fill")
                    .font(.system(size: 17))
                    .foregroundStyle(.secondary)

                VStack(alignment: .leading, spacing: 2) {
                    Text(URL(fileURLWithPath: item.summary.mountPoint).lastPathComponent)
                        .font(.system(size: 14, weight: .semibold))
                    Text(verbatim: "\(item.summary.mountPoint)  •  NFSv3 127.0.0.1:\(item.summary.nfsPort)  •  Indexed in \(String(format: "%.1f", item.summary.indexTimeMs)) ms")
                        .font(.system(size: 11))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }

                Spacer()

                Button {
                    manager.revealInFinder(path: item.summary.mountPoint)
                } label: {
                    Label("Finder", systemImage: "folder")
                }
                .buttonStyle(.bordered)
                .controlSize(.small)

                Button {
                    manager.sendToResolve(item: item)
                } label: {
                    Label("Import to Resolve", systemImage: "film")
                }
                .buttonStyle(.borderedProminent)
                .tint(.orange)
                .controlSize(.small)
                .disabled(manager.isImportingToResolve)

                Button {
                    manager.exportClips(item: item, indices: Array(item.clips.indices))
                } label: {
                    Label("Export All…", systemImage: "square.and.arrow.up")
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
                .help("Write every clip of this mount as CinemaDNG folders to a folder you choose")

                Button(role: .destructive) {
                    manager.unmount(item: item)
                } label: {
                    Label("Unmount", systemImage: "eject.fill")
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
            }

            Divider()

            ClipTableView(item: item)
        }
        .padding(12)
        .background(
            RoundedRectangle(cornerRadius: 8)
                .fill(Color(nsColor: .controlBackgroundColor))
        )
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .stroke(Color.primary.opacity(0.08), lineWidth: 1)
        )
    }
}

/// Card for a mount that is still being indexed: overall progress, then one row per clip file
/// with its state (waiting / indexing / ready / failed). Mirrors the Windows app.
struct PendingMountCardView: View {
    @ObservedObject var pending: PendingMount

    private var done: Int {
        pending.clips.filter { $0.state != .waiting && $0.state != .loading }.count
    }

    private var headline: String {
        if pending.attaching { return "Mounting the volume…" }
        if pending.clips.isEmpty { return "Looking for clips…" }
        let failed = pending.failedNames.count
        return "Indexing clips… \(done) / \(pending.clips.count)" + (failed > 0 ? "   (\(failed) failed)" : "")
    }

    private func look(_ state: PendingMount.ClipState) -> (String, String, Color) {
        switch state {
        case .waiting: return ("clock", "Waiting", .secondary)
        case .loading: return ("arrow.triangle.2.circlepath", "Indexing…", .orange)
        case .ready: return ("checkmark.circle.fill", "Ready", .green)
        case .failed(let msg): return ("exclamationmark.triangle.fill", "Failed: \(msg)", .red)
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
                ProgressView().controlSize(.small)
                VStack(alignment: .leading, spacing: 2) {
                    Text(pending.title)
                        .font(.system(size: 14, weight: .semibold))
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Text(headline)
                        .font(.system(size: 11))
                        .foregroundStyle(.orange)
                }
                Spacer()
            }
            ProgressView(value: Double(done), total: Double(max(pending.clips.count, 1)))
                .tint(.orange)
            if !pending.clips.isEmpty {
                Divider()
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(pending.clips) { clip in
                        let (icon, label, color) = look(clip.state)
                        HStack(spacing: 8) {
                            Image(systemName: icon)
                                .foregroundStyle(color)
                                .frame(width: 16)
                            Text(clip.name)
                                .font(.system(size: 12, design: .monospaced))
                                .foregroundStyle(clip.state == .waiting ? .secondary : .primary)
                                .lineLimit(1)
                                .truncationMode(.middle)
                            Spacer()
                            Text(label)
                                .font(.system(size: 11))
                                .foregroundStyle(color)
                                .lineLimit(1)
                                .frame(maxWidth: 260, alignment: .trailing)
                        }
                    }
                }
            }
        }
        .padding(12)
        .background(
            RoundedRectangle(cornerRadius: 8)
                .fill(Color(nsColor: .controlBackgroundColor))
        )
        .overlay(
            RoundedRectangle(cornerRadius: 8)
                .stroke(Color.primary.opacity(0.08), lineWidth: 1)
        )
    }
}

struct MenuBarDropdownView: View {
    @ObservedObject var manager = MountManager.shared
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        Button("Open CineFS Window...") {
            NSApp.activate(ignoringOtherApps: true)
            openWindow(id: "main")
        }
        .keyboardShortcut("o", modifiers: [.command])

        Button("Add Clip or Folder...") {
            manager.promptAddDialog()
        }
        .keyboardShortcut("a", modifiers: [.command])

        Button("Select DaVinci Resolve.app...") {
            manager.promptChooseResolveApp()
        }

        Divider()

        if manager.mounts.isEmpty {
            Text("No Active Mounts")
                .foregroundStyle(.secondary)
        } else {
            ForEach(manager.mounts) { item in
                let name = URL(fileURLWithPath: item.summary.mountPoint).lastPathComponent
                Menu("\(name) (\(item.summary.clips.count) clip\(item.summary.clips.count == 1 ? "" : "s"))") {
                    Button("Show in Finder") {
                        manager.revealInFinder(path: item.summary.mountPoint)
                    }
                    Button("Import All Clips to DaVinci Resolve") {
                        manager.sendToResolve(item: item)
                    }
                    Divider()
                    Button("Unmount") {
                        manager.unmount(item: item)
                    }
                }
            }
            Divider()
            Button("Unmount All") {
                manager.unmountAllSync()
            }
        }

        Divider()

        Button("About CineFS") { showAboutPanel() }

        Button("Quit CineFS") {
            manager.unmountAllSync()
            NSApplication.shared.terminate(nil)
        }
        .keyboardShortcut("q", modifiers: [.command])
    }
}

/// Standard macOS About panel (icon, name, version and copyright come from Info.plist) with a
/// clickable link to the project page as credits.
@MainActor
func showAboutPanel() {
    let projectURL = "https://github.com/ozcancelik/CineFS"
    let paragraph = NSMutableParagraphStyle()
    paragraph.alignment = .center
    let base: [NSAttributedString.Key: Any] = [
        .font: NSFont.systemFont(ofSize: 11),
        .foregroundColor: NSColor.labelColor,
        .paragraphStyle: paragraph,
    ]
    let credits = NSMutableAttributedString(
        string: "Virtual CinemaDNG for .MLV, .mcraw and .braw clips.\n\n",
        attributes: base
    )
    var link = base
    link[.link] = URL(string: projectURL)
    credits.append(NSAttributedString(string: "github.com/ozcancelik/CineFS", attributes: link))
    credits.append(NSAttributedString(string: "\n\nFree and open source under MIT or Apache-2.0.", attributes: base))

    NSApp.activate(ignoringOtherApps: true)
    // An empty .version hides the "(build number)" after the version.
    NSApp.orderFrontStandardAboutPanel(options: [.credits: credits, .version: ""])
}

@main
struct CineFSApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) var appDelegate
    @ObservedObject private var manager = MountManager.shared

    var body: some Scene {
        Window("CineFS", id: "main") {
            MainMountWindowView()
        }
        .defaultSize(width: 740, height: 480)
        .commands {
            CommandGroup(replacing: .appInfo) {
                Button("About CineFS") { showAboutPanel() }
            }
        }

        MenuBarExtra {
            MenuBarDropdownView()
        } label: {
            HStack(spacing: 4) {
                Image(systemName: "film.stack")
                if !manager.mounts.isEmpty {
                    Text(verbatim: "\(manager.mounts.count)")
                }
            }
        }
    }
}
