import Foundation

enum OutputRouteKind: Equatable {
    case builtIn
    case external
}

enum InterruptedPrior: Equatable {
    case idle
    case starting
    case playing
    case pausedByUser
    case pausedByRoute
    case pausedAfterInterruption

    var phase: PlaybackPhase {
        switch self {
        case .idle: return .idle
        case .starting: return .starting
        case .playing: return .playing
        case .pausedByUser: return .pausedByUser
        case .pausedByRoute: return .pausedByRoute
        case .pausedAfterInterruption: return .pausedAfterInterruption
        }
    }

    static func from(_ phase: PlaybackPhase) -> InterruptedPrior {
        switch phase {
        case .idle: return .idle
        case .starting: return .starting
        case .playing: return .playing
        case .pausedByUser: return .pausedByUser
        case .pausedByRoute: return .pausedByRoute
        case .pausedAfterInterruption: return .pausedAfterInterruption
        case .interrupted(_, let prior): return prior
        }
    }
}

enum PlaybackPhase: Equatable {
    case idle
    case starting
    case playing
    case pausedByUser
    case pausedByRoute
    case pausedAfterInterruption
    case interrupted(resumeIfAllowed: Bool, prior: InterruptedPrior)
}

enum SkipAction: Equatable {
    case play
    case stayPaused
    case ignore
}

/// One source of truth for whether output may reopen and whether the decoder
/// may resume. Pause holds always win over an in-flight play. The gate is
/// marked playing only after output has opened and the decoder has resumed.
struct PlaybackGate: Equatable {
    private(set) var phase: PlaybackPhase = .idle
    private(set) var retries = 0
    private(set) var lastRoute: OutputRouteKind?
    static let maxRetries = 3

    var isInterrupted: Bool {
        if case .interrupted = phase { return true }
        return false
    }

    /// True while the gate still intends to play once output is open.
    var wantsPlayback: Bool {
        switch phase {
        case .starting, .playing:
            return true
        case .idle, .pausedByUser, .pausedByRoute, .pausedAfterInterruption, .interrupted:
            return false
        }
    }

    var keepsDecoderPaused: Bool {
        !wantsPlayback && phase != .idle
    }

    /// Reopen is refused while interrupted, after an unplug, or after an
    /// interruption that must not resume. A user pause may restart a still
    /// running engine for a rate change, and leaves a stopped engine stopped.
    func allowsReopen(engineRunning: Bool) -> Bool {
        switch phase {
        case .interrupted, .pausedByRoute, .pausedAfterInterruption:
            return false
        case .pausedByUser:
            return engineRunning
        case .idle, .starting, .playing:
            if !engineRunning && retries >= Self.maxRetries {
                return false
            }
            return true
        }
    }

    /// Records the current route. Returns true when headphones, USB, or
    /// another external output just disappeared and the speaker took over.
    @discardableResult
    mutating func noteRoute(_ kind: OutputRouteKind) -> Bool {
        let unplugged = lastRoute == .external && kind == .builtIn
        lastRoute = kind
        if unplugged {
            enterRoutePause()
        }
        return unplugged
    }

    mutating func enterRoutePause() {
        phase = .pausedByRoute
        retries = 0
    }

    /// A pause command keeps an unplug hold. During an interruption it
    /// cancels the pending resume.
    mutating func userPaused() {
        switch phase {
        case .interrupted:
            phase = .interrupted(resumeIfAllowed: false, prior: .pausedByUser)
        case .pausedByRoute:
            break
        case .idle, .starting, .playing, .pausedByUser, .pausedAfterInterruption:
            phase = .pausedByUser
        }
    }

    /// User asked to play. Returns false while an interruption is active.
    mutating func userStartedPlay() -> Bool {
        if case .interrupted = phase { return false }
        phase = .starting
        retries = 0
        return true
    }

    /// Call only after output has opened and the decoder has resumed.
    mutating func markPlaying() {
        if phase == .starting {
            phase = .playing
        }
    }

    mutating func playSucceeded() {
        markPlaying()
    }

    /// A failed start stays recoverable only while the gate still wants
    /// playback. Holds are left unchanged.
    mutating func playFailed() {
        if phase == .starting {
            phase = .idle
        }
    }

    /// Interruption resume follows the gate, not a transient decoder flag.
    /// Starting or playing means a resume is allowed if the system asks.
    mutating func interruptionBegan() {
        let prior = InterruptedPrior.from(phase)
        let resumeIfAllowed: Bool
        switch phase {
        case .starting, .playing:
            resumeIfAllowed = true
        case .interrupted(let allowed, _):
            resumeIfAllowed = allowed
        case .idle, .pausedByUser, .pausedByRoute, .pausedAfterInterruption:
            resumeIfAllowed = false
        }
        phase = .interrupted(resumeIfAllowed: resumeIfAllowed, prior: prior)
        retries = 0
    }

    /// Returns true when recovery should reopen output and then resume.
    /// The gate stays `.starting` until that resume actually finishes.
    mutating func interruptionEnded(shouldResume: Bool) -> Bool {
        guard case .interrupted(let resumeIfAllowed, let prior) = phase else {
            return false
        }
        if shouldResume && resumeIfAllowed {
            phase = .starting
            retries = 0
            return true
        }
        if resumeIfAllowed {
            phase = .pausedAfterInterruption
        } else {
            phase = prior.phase == .starting || prior.phase == .playing
                ? .pausedAfterInterruption
                : prior.phase
        }
        return false
    }

    mutating func resetRetries() {
        retries = 0
    }

    mutating func noteReopenSuccess() {
        retries = 0
    }

    mutating func noteReopenFailure() {
        retries += 1
    }

    /// Skip is a play request, except after an unplug, where playback stays
    /// paused so audio does not jump to the speaker. The gate stays
    /// `.starting` until output opens and the decoder is running.
    mutating func userSkippedTrack() -> SkipAction {
        switch phase {
        case .interrupted:
            return .ignore
        case .pausedByRoute:
            return .stayPaused
        case .pausedByUser, .pausedAfterInterruption, .idle, .starting, .playing:
            phase = .starting
            retries = 0
            return .play
        }
    }

    func seekKeepsPause() -> Bool {
        keepsDecoderPaused
    }

    /// The decoder may resume only after the engine actually opened.
    func allowsDecoderResume(outputOpened: Bool) -> Bool {
        outputOpened && wantsPlayback
    }
}

/// Owns one in-flight track load or skip. A later load invalidates an earlier
/// completion, so that completion cannot release the lock or resume the old track.
struct TrackLoadLock: Equatable {
    private(set) var token: UInt64 = 0
    private(set) var inFlight = false

    mutating func begin() -> UInt64 {
        token += 1
        inFlight = true
        return token
    }

    /// Returns true only when this completion still owns the current load.
    @discardableResult
    mutating func finish(_ started: UInt64) -> Bool {
        guard inFlight, started == token else { return false }
        inFlight = false
        return true
    }
}

/// Library track of a play that has not opened yet. A retry must reopen that
/// track, not resume whatever the decoder still holds, and not trust a library
/// index after a later scan.
struct PendingTrackStart: Equatable {
    private(set) var index: Int?
    private(set) var path: String?
    private(set) var trackId: String?
    private(set) var cueStart: Double?

    var isPending: Bool { path != nil && trackId != nil }

    mutating func select(index: Int, path: String, trackId: String, cueStart: Double? = nil) {
        self.index = index
        self.path = path
        self.trackId = trackId
        self.cueStart = cueStart
    }

    mutating func clear() {
        index = nil
        path = nil
        trackId = nil
        cueStart = nil
    }

    /// Index of the selected track in the current library. A reused index is
    /// ignored when that slot now holds a different track.
    func resolvedIndex(in tracks: [LibraryTrack]) -> Int? {
        guard let path, let trackId else { return nil }
        if let index, tracks.indices.contains(index),
           tracks[index].path == path, tracks[index].trackId == trackId,
           tracks[index].cueStart == cueStart {
            return index
        }
        return tracks.firstIndex {
            $0.path == path && $0.trackId == trackId && $0.cueStart == cueStart
        }
    }
}
