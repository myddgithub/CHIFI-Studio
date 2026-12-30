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
/// may resume. Pause holds always win over an in-flight play.
struct PlaybackGate: Equatable {
    private(set) var phase: PlaybackPhase = .idle
    private(set) var retries = 0
    private(set) var lastRoute: OutputRouteKind?
    static let maxRetries = 3

    var isInterrupted: Bool {
        if case .interrupted = phase { return true }
        return false
    }

    var keepsDecoderPaused: Bool {
        switch phase {
        case .pausedByUser, .pausedByRoute, .pausedAfterInterruption, .interrupted:
            return true
        case .idle, .starting, .playing:
            return false
        }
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

    mutating func userPaused() {
        if case .interrupted = phase { return }
        phase = .pausedByUser
    }

    /// User asked to play. Returns false while an interruption is active.
    mutating func userStartedPlay() -> Bool {
        if case .interrupted = phase { return false }
        phase = .starting
        retries = 0
        return true
    }

    mutating func playSucceeded() {
        if phase == .starting {
            phase = .playing
        }
    }

    mutating func playFailed() {
        if phase == .starting {
            phase = .idle
        }
    }

    mutating func interruptionBegan(decoderPlaying: Bool) {
        let prior = InterruptedPrior.from(phase)
        phase = .interrupted(resumeIfAllowed: decoderPlaying, prior: prior)
        retries = 0
    }

    /// Returns true when output should reopen and only then resume the decoder.
    mutating func interruptionEnded(shouldResume: Bool) -> Bool {
        guard case .interrupted(let resumeIfAllowed, let prior) = phase else {
            return false
        }
        if shouldResume && resumeIfAllowed {
            phase = .playing
            retries = 0
            return true
        }
        phase = resumeIfAllowed ? .pausedAfterInterruption : prior.phase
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
    /// paused so audio does not jump to the speaker.
    mutating func userSkippedTrack() -> SkipAction {
        switch phase {
        case .interrupted:
            return .ignore
        case .pausedByRoute:
            return .stayPaused
        case .pausedByUser, .pausedAfterInterruption, .idle, .starting, .playing:
            phase = .playing
            retries = 0
            return .play
        }
    }

    func seekKeepsPause() -> Bool {
        keepsDecoderPaused
    }

    /// The decoder may resume only after the engine actually opened.
    func allowsDecoderResume(outputOpened: Bool) -> Bool {
        guard outputOpened else { return false }
        switch phase {
        case .starting, .playing:
            return true
        case .idle, .pausedByUser, .pausedByRoute, .pausedAfterInterruption, .interrupted:
            return false
        }
    }
}
