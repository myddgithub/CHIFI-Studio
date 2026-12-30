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

    private let engineQueue = DispatchQueue(label: "studio.chifi.engine")
    private let audio = AudioOutput()
    private var timer: Timer?
    private var refreshing = false
    private var applyingRoute = false
    /// PCM rate of the track we intend to play. Recovery uses this, not a
    /// possibly stale status snapshot from the previous track.
    private var intendedPcmRate: UInt32 = 0
    private var userPaused = false
    private var interrupted = false
    private var resumeAfterInterruption = false
    /// Interruption ended without `shouldResume`. Stay stopped until the user plays.
    private var holdAfterInterruption = false
    private var routePaused = false
    private var outputRetries = 0
    private let maxOutputRetries = 3
    private var routeObserver: NSObjectProtocol?
    private var configObserver: NSObjectProtocol?
    private var interruptionObserver: NSObjectProtocol?

    init() {
        configureSession()
        configureRemoteCommands()
        observeRouteChanges()
        refreshRouteLabels()
        DispatchQueue.main.async { [weak self] in
            self?.reopenOutput()
        }
        engineQueue.async {
            chifi_set_volume(0.85)
            chifi_set_follow_source_rate(true)
        }
        timer = Timer.scheduledTimer(withTimeInterval: 0.25, repeats: true) { [weak self] _ in
            Task { @MainActor in
                self?.refresh()
            }
        }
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
        busy = true
        errorText = ""
        userPaused = false
        routePaused = false
        holdAfterInterruption = false
        outputRetries = 0
        engineQueue.async {
            let prepared = Engine.prepare(index)
            Task { @MainActor in
                let pcm = (Engine.decodeList(prepared) as PrepareInfo?)?.pcmRate ?? 0
                self.intendedPcmRate = pcm
                self.reopenOutput()
                guard self.audio.isRunning else {
                    self.busy = false
                    return
                }
                self.engineQueue.async {
                    let result = Engine.play(index)
                    let lyricJSON = Engine.lyrics()
                    Task { @MainActor in
                        self.busy = false
                        if result != "ok" {
                            self.errorText = result
                        }
                        self.lyrics = Engine.decodeList(lyricJSON) ?? []
                        self.refresh()
                    }
                }
            }
        }
    }

    func togglePlay() {
        if status.playing {
            pausePlayback(userInitiated: true)
        } else if status.title.isEmpty {
            if !tracks.isEmpty { play(0) }
        } else {
            resumePlayback()
        }
    }

    func next() {
        engineQueue.async {
            _ = Engine.next()
            let lyricJSON = Engine.lyrics()
            let statusJSON = Engine.status()
            Task { @MainActor in
                self.lyrics = Engine.decodeList(lyricJSON) ?? []
                self.adoptTrackRate(from: statusJSON)
                self.refresh()
            }
        }
    }

    func previous() {
        engineQueue.async {
            _ = Engine.previous()
            let lyricJSON = Engine.lyrics()
            let statusJSON = Engine.status()
            Task { @MainActor in
                self.lyrics = Engine.decodeList(lyricJSON) ?? []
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
        if canAutoRecover || audio.isRunning {
            reopenOutput()
        }
    }

    func seek(_ secs: Double) {
        engineQueue.async { _ = Engine.seek(secs) }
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
        outputRetries = 0
        reopenOutput()
        let follow = followRate
        engineQueue.async { chifi_set_follow_source_rate(follow) }
    }

    /// Reopen output for `intendedPcmRate` and tell the decoder the rate the
    /// engine actually opened. Does nothing while interrupted, user-paused
    /// with a stopped engine, or after headphones were unplugged.
    func reopenOutput() {
        guard !interrupted else { return }
        if (userPaused || routePaused || holdAfterInterruption) && !audio.isRunning && !busy {
            return
        }
        guard !applyingRoute else { return }
        applyingRoute = true
        defer { applyingRoute = false }

        refreshRouteLabels()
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
        let applied = audio.apply(requestedRate: Double(requested), usbAudio: usbAudioConnected)
        sessionRate = UInt32(applied.rate.rounded())
        guard applied.started else {
            outputRetries += 1
            errorText = "无法重新打开音频输出"
            return
        }
        outputRetries = 0
        if errorText == "无法重新打开音频输出" {
            errorText = ""
        }
        let actualHz = sessionRate
        engineQueue.async {
            _ = chifi_set_output_rate(actualHz)
        }
    }

    private var canAutoRecover: Bool {
        !interrupted && !userPaused && !routePaused && !holdAfterInterruption
            && outputRetries < maxOutputRetries
    }

    private func pausePlayback(userInitiated: Bool) {
        if userInitiated {
            userPaused = true
        }
        engineQueue.async { chifi_pause() }
    }

    private func resumePlayback() {
        userPaused = false
        routePaused = false
        holdAfterInterruption = false
        outputRetries = 0
        if !audio.isRunning {
            reopenOutput()
        }
        engineQueue.async { chifi_resume() }
    }

    private func refresh() {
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
                    if !self.busy, decoded.pcmRate > 0, decoded.pcmRate != self.intendedPcmRate {
                        self.intendedPcmRate = decoded.pcmRate
                        if self.canAutoRecover || self.audio.isRunning {
                            self.reopenOutput()
                        }
                    } else if !self.audio.isRunning, self.canAutoRecover {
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
        engineQueue.async {
            let json = Engine.lyrics()
            Task { @MainActor in
                self.lyrics = Engine.decodeList(json) ?? []
            }
        }
    }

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
                    self.routePaused = true
                    self.pausePlayback(userInitiated: false)
                    self.audio.stop()
                    self.refreshRouteLabels()
                    return
                }
                self.routePaused = false
                self.outputRetries = 0
                if self.canAutoRecover || self.busy {
                    self.reopenOutput()
                } else {
                    self.refreshRouteLabels()
                }
            }
        }
        configObserver = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange,
            object: nil,
            queue: .main
        ) { [weak self] _ in
            Task { @MainActor in
                guard let self else { return }
                guard self.canAutoRecover || self.busy else { return }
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
            interrupted = true
            resumeAfterInterruption = status.playing && !userPaused && !routePaused
            if status.playing {
                pausePlayback(userInitiated: false)
            }
            audio.stop()
        case .ended:
            interrupted = false
            let optionsValue = notification.userInfo?[AVAudioSessionInterruptionOptionKey] as? UInt
            let shouldResume = optionsValue.map { AVAudioSession.InterruptionOptions(rawValue: $0).contains(.shouldResume) } ?? false
            if shouldResume && resumeAfterInterruption && !userPaused && !routePaused {
                holdAfterInterruption = false
                outputRetries = 0
                reopenOutput()
                engineQueue.async { chifi_resume() }
            } else if resumeAfterInterruption {
                // Stay paused until the user plays. Refresh must not reopen
                // the engine onto the speaker after a call or alarm.
                holdAfterInterruption = true
            }
            resumeAfterInterruption = false
        @unknown default:
            break
        }
    }

    private func refreshRouteLabels() {
        let route = audio.currentRoute()
        outputDeviceName = route.deviceName
        outputPortLabel = route.portLabel
        usbAudioConnected = route.usbAudio
        if route.sessionRate > 0 {
            sessionRate = UInt32(route.sessionRate.rounded())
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
