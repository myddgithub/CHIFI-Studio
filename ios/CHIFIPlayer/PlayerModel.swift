import AVFoundation
import Combine
import Foundation
import MediaPlayer

@MainActor
final class PlayerModel: ObservableObject {
    static let standardRates: [UInt32] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000]

    @Published var host = UserDefaults.standard.string(forKey: "nas.host") ?? ""
    @Published var share = UserDefaults.standard.string(forKey: "nas.share") ?? "Music"
    @Published var user = UserDefaults.standard.string(forKey: "nas.user") ?? ""
    @Published var password = ""
    @Published var root = UserDefaults.standard.string(forKey: "nas.root") ?? ""
    @Published var connected = false
    @Published var folder = ""
    @Published var items: [DirItem] = []
    @Published var tracks: [LibraryTrack] = []
    @Published var status = PlayerStatus.empty
    @Published var lyrics: [LyricLine] = []
    @Published var volume: Float = 0.85
    @Published var eqOn = false
    @Published var eqGains: [Float] = Array(repeating: 0, count: 10)
    @Published var replayGain = false
    @Published var followRate = UserDefaults.standard.object(forKey: "dac.followSource") as? Bool
        ?? UserDefaults.standard.object(forKey: "output.followRate") as? Bool
        ?? true
    @Published var dacFixedRate: UInt32 = {
        let stored = UserDefaults.standard.integer(forKey: "dac.fixedRate")
        return stored > 0 ? UInt32(stored) : 48_000
    }()
    @Published var dacMaxRate: UInt32 = {
        let stored = UserDefaults.standard.integer(forKey: "dac.maxRate")
        return stored > 0 ? min(UInt32(stored), 192_000) : 192_000
    }()
    @Published var outputDeviceName = "系统输出"
    @Published var outputPortLabel = "未连接"
    @Published var usbAudioConnected = false
    @Published var sessionRate: UInt32 = 48_000
    @Published var requestedRate: UInt32 = 48_000
    @Published var errorText = ""
    @Published var busy = false
    /// True while a track load or skip is in flight. Connect and scan stay
    /// disabled for that interval without sharing the load lock.
    @Published var trackLoading = false

    private let engineQueue = DispatchQueue(label: "studio.chifi.engine")
    /// Bumped whenever playback must stay stopped. A start queued before that
    /// bump pauses itself if it lands afterward.
    private let commandEpoch = CommandEpoch()
    private let audio = AudioOutput()
    private var timer: Timer?
    private var refreshing = false
    private var applyingRoute = false
    /// Generation of the latest queued rate operation; an older completion
    /// must not unmute or report a failure over a newer one.
    private var rateOpGeneration: UInt64 = 0
    /// Generation of the latest mixer mute; only the newest rate switch that
    /// muted the mixer is allowed to unmute it.
    private var muteGeneration: UInt64 = 0
    /// PCM rate of the track we intend to play. Recovery uses this, not a
    /// possibly stale status snapshot from the previous track.
    private var intendedPcmRate: UInt32 = 0
    /// Playback holds, interruption, and retry budget. Reopen and resume
    /// decisions go through this gate instead of separate pause flags.
    private var gate = PlaybackGate()
    /// Track loads and skips use their own lock. Connect and scan keep `busy`.
    private var trackLoad = TrackLoadLock()
    /// Selected library index waiting for output to open.
    private var pendingPlay = PendingTrackStart()
    private var routeObserver: NSObjectProtocol?
    private var configObserver: NSObjectProtocol?
    private var interruptionObserver: NSObjectProtocol?

    init() {
        configureSession()
        configureRemoteCommands()
        observeRouteChanges()
        syncRoute()
        DispatchQueue.main.async { [weak self] in
            self?.reopenOutput()
        }
        engineQueue.async {
            chifi_set_volume(0.85)
            chifi_set_follow_source_rate(true)
        }
        timer = Timer.scheduledTimer(withTimeInterval: 0.1, repeats: true) { [weak self] _ in
            Task { @MainActor in
                self?.refresh()
            }
        }
        #if DEBUG
        loadDemoLyricsIfRequested()
        #endif
    }

    deinit {
        if let routeObserver {
            NotificationCenter.default.removeObserver(routeObserver)
        }
        if let configObserver {
            NotificationCenter.default.removeObserver(configObserver)
        }
        if let interruptionObserver {
            NotificationCenter.default.removeObserver(interruptionObserver)
        }
    }

    func connect() {
        guard !trackLoad.inFlight else { return }
        busy = true
        errorText = ""
        let host = host, share = share, user = user, password = password, root = root
        engineQueue.async {
            let result = Engine.connect(host: host, share: share, user: user, password: password, root: root)
            let listed = result == "ok" ? Engine.list("") : ""
            Task { @MainActor in
                self.busy = false
                if result == "ok" {
                    self.connected = true
                    self.saveSettings()
                    self.folder = ""
                    if let decoded: [DirItem] = Engine.decodeList(listed) {
                        self.items = decoded
                    } else {
                        self.errorText = listed
                    }
                } else {
                    self.connected = false
                    self.errorText = result
                }
            }
        }
    }

    func browse(_ path: String) {
        folder = path
        engineQueue.async {
            let json = Engine.list(path)
            Task { @MainActor in
                if let decoded: [DirItem] = Engine.decodeList(json) {
                    self.items = decoded
                    self.errorText = ""
                } else {
                    self.errorText = json
                }
            }
        }
    }

    func scanCurrentFolder() {
        guard !trackLoad.inFlight else { return }
        busy = true
        let folder = folder
        engineQueue.async {
            let json = Engine.scan(folder)
            Task { @MainActor in
                self.busy = false
                if let decoded: [LibraryTrack] = Engine.decodeList(json) {
                    self.tracks = decoded
                    self.errorText = decoded.isEmpty ? "这个文件夹里没有可播放的曲目" : "已扫描 \(decoded.count) 首"
                } else {
                    self.errorText = json
                }
            }
        }
    }

    func play(_ index: Int) {
        guard !busy else {
            errorText = "正在扫描或连接，请稍候"
            return
        }
        guard gate.userStartedPlay() else {
            errorText = "通话或系统占用音频时无法开始播放"
            return
        }
        if tracks.indices.contains(index) {
            let track = tracks[index]
            pendingPlay.select(
                index: index,
                path: track.path,
                trackId: track.trackId,
                cueStart: track.cueStart
            )
        } else {
            pendingPlay.clear()
        }
        let load = beginTrackLoad()
        errorText = ""
        engineQueue.async {
            let prepared = Engine.prepare(index)
            Task { @MainActor in
                guard self.trackLoad.token == load else { return }
                let pcm = (Engine.decodeList(prepared) as PrepareInfo?)?.pcmRate ?? 0
                self.intendedPcmRate = pcm
                guard self.gate.wantsPlayback else {
                    self.finishTrackLoad(load)
                    return
                }
                guard self.reopenOutput(restartCurrent: false),
                      self.gate.allowsDecoderResume(outputOpened: self.audio.isRunning) else {
                    self.finishTrackLoad(load)
                    if self.gate.phase == .starting, self.errorText.isEmpty {
                        self.errorText = "无法重新打开音频输出"
                    }
                    return
                }
                let epoch = self.commandEpoch.current()
                self.engineQueue.async {
                    let result = Engine.play(index)
                    if self.commandEpoch.current() != epoch {
                        chifi_pause()
                    }
                    let lyricJSON = Engine.lyrics()
                    let decoderPlaying = chifi_is_playing()
                    Task { @MainActor in
                        guard self.finishTrackLoad(load) else { return }
                        if result != "ok" {
                            self.errorText = result
                            self.gate.playFailed()
                            self.pendingPlay.clear()
                        } else if self.gate.wantsPlayback, decoderPlaying, self.audio.isRunning {
                            self.gate.markPlaying()
                            self.status.playing = true
                            self.pendingPlay.clear()
                        } else {
                            self.enqueuePause()
                            self.status.playing = false
                        }
                        self.lyrics = Engine.decodeList(lyricJSON) ?? []
                        self.refresh()
                    }
                }
            }
        }
    }

    func togglePlay() {
        if gate.phase == .playing || status.playing {
            pausePlayback(userInitiated: true)
        } else if trackLoad.inFlight {
            // The play button still shows Play while a start is loading.
            // A second tap must not cancel that start. Pause is a separate command.
            return
        } else if pendingPlay.isPending {
            // A library start that never opened stays pending across a failed
            // reopen, an unplug, or an interruption. Play retries that track.
            retryPendingLibraryStart()
        } else if gate.phase == .starting {
            // A failed reopen leaves the gate starting after the load ends.
            _ = gate.userStartedPlay()
            finishPendingPlayback()
        } else if status.title.isEmpty {
            if !tracks.isEmpty { play(0) }
        } else {
            resumePlayback()
        }
    }

    func next() {
        skipTrack { Engine.next() }
    }

    func previous() {
        skipTrack { Engine.previous() }
    }

    private func skipTrack(_ change: @escaping () -> String) {
        guard !busy else {
            errorText = "正在扫描或连接，请稍候"
            return
        }
        let action = gate.userSkippedTrack()
        guard action != .ignore else { return }
        pendingPlay.clear()
        let load = beginTrackLoad()
        if action == .play {
            _ = reopenOutput(restartCurrent: false)
        }
        let epoch = commandEpoch.current()
        engineQueue.async {
            _ = change()
            if action != .play || self.commandEpoch.current() != epoch {
                chifi_pause()
            }
            let lyricJSON = Engine.lyrics()
            let statusJSON = Engine.status()
            let decoderPlaying = chifi_is_playing()
            Task { @MainActor in
                guard self.finishTrackLoad(load) else { return }
                self.lyrics = Engine.decodeList(lyricJSON) ?? []
                if action == .play, self.gate.wantsPlayback, decoderPlaying, self.audio.isRunning {
                    self.gate.markPlaying()
                    self.status.playing = true
                } else {
                    self.enqueuePause()
                    self.status.playing = false
                }
                self.adoptTrackRate(from: statusJSON)
                self.refresh()
            }
        }
    }

    /// Take the new track's PCM rate before the next recovery or route change.
    private func adoptTrackRate(from statusJSON: String) {
        guard let decoded: PlayerStatus = Engine.decodeList(statusJSON), decoded.pcmRate > 0 else { return }
        guard decoded.pcmRate != intendedPcmRate else { return }
        intendedPcmRate = decoded.pcmRate
        reopenOutput()
    }

    func seek(_ secs: Double) {
        let keepPaused = gate.seekKeepsPause()
        let epoch = commandEpoch.current()
        engineQueue.async {
            _ = Engine.seek(secs)
            if keepPaused || self.commandEpoch.current() != epoch {
                chifi_pause()
            }
            Task { @MainActor in
                if self.gate.seekKeepsPause() {
                    self.enqueuePause()
                    self.status.playing = false
                }
            }
        }
    }

    func applyVolume() {
        let volume = volume
        engineQueue.async { chifi_set_volume(volume) }
    }

    func applyEq() {
        let enabled = eqOn
        let gains = eqGains
        engineQueue.async {
            gains.withUnsafeBufferPointer { buffer in
                chifi_set_eq(enabled, buffer.baseAddress)
            }
        }
    }

    func applyReplayGain() {
        let enabled = replayGain
        engineQueue.async { chifi_set_replaygain(enabled) }
    }

    func applyFollowRate() {
        applyDacSettings()
    }

    func applyDacSettings() {
        if dacFixedRate > dacMaxRate {
            dacFixedRate = dacMaxRate
        }
        saveDacSettings()
        gate.resetRetries()
        reopenOutput()
        let follow = followRate
        engineQueue.async { chifi_set_follow_source_rate(follow) }
    }

    /// Reopen output for `intendedPcmRate` and tell the decoder the rate the
    /// engine actually opened. Every recovery path uses this check.
    @discardableResult
    func reopenOutput(restartCurrent: Bool = true) -> Bool {
        syncRoute()
        guard gate.allowsReopen(engineRunning: audio.isRunning) else { return false }
        guard !applyingRoute else { return audio.isRunning }
        applyingRoute = true
        defer { applyingRoute = false }

        let session = AVAudioSession.sharedInstance()
        let sessionHz = UInt32((session.sampleRate > 0 ? session.sampleRate : 48_000).rounded())
        let requested = chifi_requested_output_rate(
            usbAudioConnected,
            intendedPcmRate,
            sessionHz,
            followRate,
            dacFixedRate,
            dacMaxRate
        )
        requestedRate = requested
        rateOpGeneration &+= 1
        let op = rateOpGeneration
        let wasRunning = audio.isRunning
        let oldRate = audio.openedRate
        let mutes = wasRunning && (
            abs(Double(requested) - oldRate) >= 1 ||
            abs(Double(sessionHz) - oldRate) >= 1
        )
        var muteToken: UInt64 = 0
        if mutes {
            muteGeneration &+= 1
            muteToken = muteGeneration
            audio.setMuted(true)
        }
        let applied = audio.apply(requestedRate: Double(requested), usbAudio: usbAudioConnected)
        sessionRate = UInt32(applied.rate.rounded())
        guard applied.started else {
            if mutes, muteGeneration == muteToken {
                audio.setMuted(false)
            }
            gate.noteReopenFailure()
            errorText = "无法重新打开音频输出"
            return false
        }
        gate.noteReopenSuccess()
        if errorText == "无法重新打开音频输出" {
            errorText = ""
        }
        let actualHz = sessionRate
        let epoch = commandEpoch.current()
        let keepPaused = gate.keepsDecoderPaused
        engineQueue.async {
            let changed = restartCurrent
                ? chifi_set_output_rate(actualHz)
                : chifi_set_output_rate_deferred(actualHz)
            if keepPaused || self.commandEpoch.current() != epoch {
                chifi_pause()
            }
            let failed = changed == 0
            if mutes || failed {
                DispatchQueue.main.async {
                    if mutes, self.muteGeneration == muteToken {
                        self.audio.setMuted(false)
                    }
                    if failed, self.rateOpGeneration == op {
                        self.handleRateSwitchFailure()
                    }
                }
            }
        }
        return true
    }

    /// The decoder was stopped for a rate change and the restart failed (for
    /// example a transient SMB error). Rust keeps the saved position; leaving
    /// the gate paused makes the next Play retry the current track instead of
    /// claiming to play silence.
    private func handleRateSwitchFailure() {
        status.playing = false
        gate.userPaused()
        errorText = "切换采样率失败，请重试"
    }

    private func pausePlayback(userInitiated: Bool) {
        if userInitiated {
            gate.userPaused()
            pendingPlay.clear()
        }
        status.playing = false
        enqueuePause()
    }

    private func resumePlayback() {
        if pendingPlay.isPending {
            retryPendingLibraryStart()
            return
        }
        guard gate.userStartedPlay() else {
            errorText = "通话或系统占用音频时无法开始播放"
            return
        }
        finishPendingPlayback()
        if gate.phase == .starting, errorText.isEmpty, !audio.isRunning {
            errorText = "无法重新打开音频输出"
        }
    }

    /// Reopen the library track that never started. The stored index is only
    /// used when that slot still holds the same track.
    private func retryPendingLibraryStart() {
        guard let index = pendingPlay.resolvedIndex(in: tracks) else {
            pendingPlay.clear()
            errorText = "这首曲目已不在当前曲库"
            return
        }
        play(index)
    }

    /// Reopen output if needed, resume the decoder, and only then mark the
    /// gate playing. A failed reopen leaves `.starting` so recovery can finish.
    /// A pending library start must not resume the previously loaded track.
    private func finishPendingPlayback() {
        guard gate.wantsPlayback, !pendingPlay.isPending else { return }
        let opened = audio.isRunning || reopenOutput()
        guard gate.allowsDecoderResume(outputOpened: opened && audio.isRunning) else { return }
        let epoch = commandEpoch.current()
        engineQueue.async {
            if !chifi_is_playing() {
                chifi_resume()
            }
            if self.commandEpoch.current() != epoch {
                chifi_pause()
                return
            }
            let decoderPlaying = chifi_is_playing()
            Task { @MainActor in
                guard self.gate.wantsPlayback, decoderPlaying, self.audio.isRunning else { return }
                self.gate.markPlaying()
                self.status.playing = true
                self.pendingPlay.clear()
            }
        }
    }

    private func enqueuePause() {
        commandEpoch.bump()
        engineQueue.async { chifi_pause() }
    }

    private func beginTrackLoad() -> UInt64 {
        let load = trackLoad.begin()
        trackLoading = true
        return load
    }

    @discardableResult
    private func finishTrackLoad(_ load: UInt64) -> Bool {
        let finished = trackLoad.finish(load)
        if finished {
            trackLoading = false
        }
        return finished
    }

    private func refresh() {
        #if DEBUG
        if ProcessInfo.processInfo.arguments.contains("-demoLyrics") {
            return
        }
        #endif
        guard !refreshing else { return }
        refreshing = true
        engineQueue.async {
            let statusJSON = Engine.status()
            let libraryJSON = Engine.library()
            Task { @MainActor in
                self.refreshing = false
                if let decoded: PlayerStatus = Engine.decodeList(statusJSON) {
                    let titleChanged = decoded.title != self.status.title || decoded.path != self.status.path
                    self.status = decoded
                    if titleChanged {
                        self.reloadLyrics()
                    }
                    self.syncRoute()
                    var rateChanged = false
                    if !self.trackLoad.inFlight, decoded.pcmRate > 0, decoded.pcmRate != self.intendedPcmRate {
                        self.intendedPcmRate = decoded.pcmRate
                        rateChanged = true
                    }
                    if rateChanged {
                        self.reopenOutput()
                    }
                    // A load or skip owns the decoder until the new track is
                    // open. Recovery must not resume the track that is still loaded.
                    if self.gate.wantsPlayback, !self.trackLoad.inFlight, !self.pendingPlay.isPending {
                        if rateChanged || self.gate.phase != .playing || !self.audio.isRunning {
                            self.finishPendingPlayback()
                        }
                    } else if !self.gate.wantsPlayback {
                        self.reopenOutput()
                    }
                    self.updateNowPlaying()
                }
                if let decoded: [LibraryTrack] = Engine.decodeList(libraryJSON), !decoded.isEmpty {
                    self.tracks = decoded
                }
            }
        }
    }

    private func reloadLyrics() {
        #if DEBUG
        if ProcessInfo.processInfo.arguments.contains("-demoLyrics") {
            return
        }
        #endif
        engineQueue.async {
            let json = Engine.lyrics()
            Task { @MainActor in
                self.lyrics = Engine.decodeList(json) ?? []
            }
        }
    }

    #if DEBUG
    private func loadDemoLyricsIfRequested() {
        guard ProcessInfo.processInfo.arguments.contains("-demoLyrics") else { return }
        let sample = """
        [ti:Demo]
        [00:00.00]<00:00.00>你<00:00.40>好<00:00.80>世<00:01.20>界
        [00:02.00]Hello[00:02.50]karaoke[00:03.10]line
        [00:04.00]普通行歌词，没有词时间戳
        """
        lyrics = Engine.decodeList(Engine.parseLrc(sample)) ?? []
        status.title = "歌词示例"
        status.lyric = lyrics.first?.text ?? ""
        status.playing = true
        status.durationSecs = 8
        status.positionSecs = 0.9
        status.sourceRate = 96_000
        status.pcmRate = 96_000
        status.outputRate = 48_000
    }
    #endif

    private func configureSession() {
        let session = AVAudioSession.sharedInstance()
        do {
            try session.setCategory(.playback, mode: .default, options: [])
            try session.setActive(true)
        } catch {
            errorText = error.localizedDescription
        }
    }

    private func observeRouteChanges() {
        routeObserver = NotificationCenter.default.addObserver(
            forName: AVAudioSession.routeChangeNotification,
            object: AVAudioSession.sharedInstance(),
            queue: .main
        ) { [weak self] notification in
            Task { @MainActor in
                guard let self else { return }
                let reasonValue = notification.userInfo?[AVAudioSessionRouteChangeReasonKey] as? UInt
                let reason = reasonValue.flatMap(AVAudioSession.RouteChangeReason.init(rawValue:))
                if reason == .oldDeviceUnavailable {
                    // Headphones or a USB DAC unplugged. Pause so playback
                    // does not jump to the speaker.
                    self.gate.enterRoutePause()
                    self.pausePlayback(userInitiated: false)
                    self.audio.stop()
                    self.syncRoute()
                    return
                }
                self.syncRoute()
                if self.gate.phase == .playing || self.gate.phase == .starting || self.gate.phase == .idle {
                    self.gate.resetRetries()
                }
                self.reopenOutput()
            }
        }
        configObserver = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor in
                guard let self else { return }
                self.syncRoute()
                self.reopenOutput()
            }
        }
        interruptionObserver = NotificationCenter.default.addObserver(
            forName: AVAudioSession.interruptionNotification,
            object: AVAudioSession.sharedInstance(),
            queue: .main
        ) { [weak self] notification in
            Task { @MainActor in
                self?.handleInterruption(notification)
            }
        }
    }

    private func handleInterruption(_ notification: Notification) {
        let typeValue = notification.userInfo?[AVAudioSessionInterruptionTypeKey] as? UInt
        guard let typeValue, let type = AVAudioSession.InterruptionType(rawValue: typeValue) else { return }
        switch type {
        case .began:
            gate.interruptionBegan()
            pausePlayback(userInitiated: false)
            audio.stop()
        case .ended:
            let optionsValue = notification.userInfo?[AVAudioSessionInterruptionOptionKey] as? UInt
            let shouldResume = optionsValue.map { AVAudioSession.InterruptionOptions(rawValue: $0).contains(.shouldResume) } ?? false
            if gate.interruptionEnded(shouldResume: shouldResume) {
                if pendingPlay.isPending {
                    retryPendingLibraryStart()
                } else {
                    finishPendingPlayback()
                }
            } else {
                status.playing = false
                enqueuePause()
            }
        @unknown default:
            break
        }
    }

    /// Update route labels and, if an external output just disappeared,
    /// pause before any reopen can start playback on the speaker.
    private func syncRoute() {
        let route = audio.currentRoute()
        outputDeviceName = route.deviceName
        outputPortLabel = route.portLabel
        usbAudioConnected = route.usbAudio
        if route.sessionRate > 0 {
            sessionRate = UInt32(route.sessionRate.rounded())
        }
        if gate.noteRoute(routeKind(route)) {
            pausePlayback(userInitiated: false)
            audio.stop()
        }
    }

    private func routeKind(_ route: OutputRoute) -> OutputRouteKind {
        switch route.portLabel {
        case "手机喇叭", "听筒", "未连接":
            return .builtIn
        default:
            return .external
        }
    }

    private func configureRemoteCommands() {
        let center = MPRemoteCommandCenter.shared()
        center.playCommand.addTarget { [weak self] _ in
            Task { @MainActor in self?.togglePlay() }
            return .success
        }
        center.pauseCommand.addTarget { [weak self] _ in
            Task { @MainActor in
                self?.pausePlayback(userInitiated: true)
            }
            return .success
        }
        center.nextTrackCommand.addTarget { [weak self] _ in
            Task { @MainActor in self?.next() }
            return .success
        }
        center.previousTrackCommand.addTarget { [weak self] _ in
            Task { @MainActor in self?.previous() }
            return .success
        }
        center.changePlaybackPositionCommand.addTarget { [weak self] event in
            guard let event = event as? MPChangePlaybackPositionCommandEvent else { return .commandFailed }
            Task { @MainActor in self?.seek(event.positionTime) }
            return .success
        }
    }

    private func updateNowPlaying() {
        let info: [String: Any] = [
            MPMediaItemPropertyTitle: status.title,
            MPMediaItemPropertyArtist: status.artist,
            MPMediaItemPropertyAlbumTitle: status.album,
            MPNowPlayingInfoPropertyElapsedPlaybackTime: status.positionSecs,
            MPMediaItemPropertyPlaybackDuration: status.durationSecs,
            MPNowPlayingInfoPropertyPlaybackRate: status.playing ? 1.0 : 0.0,
        ]
        MPNowPlayingInfoCenter.default().nowPlayingInfo = info
    }

    private func saveSettings() {
        UserDefaults.standard.set(host, forKey: "nas.host")
        UserDefaults.standard.set(share, forKey: "nas.share")
        UserDefaults.standard.set(user, forKey: "nas.user")
        UserDefaults.standard.set(root, forKey: "nas.root")
        saveDacSettings()
    }

    private func saveDacSettings() {
        UserDefaults.standard.set(followRate, forKey: "dac.followSource")
        UserDefaults.standard.set(Int(dacFixedRate), forKey: "dac.fixedRate")
        UserDefaults.standard.set(Int(dacMaxRate), forKey: "dac.maxRate")
    }
}

/// Serial token for engine commands. Pause, interruption, and unplug bump it
/// so a start that was already queued cannot keep the decoder running.
private final class CommandEpoch: @unchecked Sendable {
    private let lock = NSLock()
    private var value: UInt64 = 0

    func current() -> UInt64 {
        lock.lock()
        defer { lock.unlock() }
        return value
    }

    func bump() {
        lock.lock()
        value += 1
        lock.unlock()
    }
}
