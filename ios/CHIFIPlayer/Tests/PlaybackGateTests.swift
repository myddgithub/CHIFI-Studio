import XCTest
@testable import CHIFIPlayer

final class PlaybackGateTests: XCTestCase {
    func testPauseHoldsWinOverStarting() {
        var gate = PlaybackGate()
        XCTAssertTrue(gate.userStartedPlay())
        XCTAssertTrue(gate.allowsReopen(engineRunning: false))

        gate.enterRoutePause()
        XCTAssertFalse(gate.allowsReopen(engineRunning: false))
        XCTAssertFalse(gate.allowsDecoderResume(outputOpened: true))

        XCTAssertTrue(gate.userStartedPlay())
        gate.userPaused()
        XCTAssertFalse(gate.allowsReopen(engineRunning: false))
        XCTAssertTrue(gate.allowsReopen(engineRunning: true))
    }

    func testUnplugIsDetectedBeforeReopen() {
        var gate = PlaybackGate()
        XCTAssertTrue(gate.userStartedPlay())
        gate.markPlaying()
        XCTAssertFalse(gate.noteRoute(.external))
        XCTAssertTrue(gate.noteRoute(.builtIn))
        XCTAssertEqual(gate.phase, .pausedByRoute)
        XCTAssertFalse(gate.allowsReopen(engineRunning: false))
    }

    func testUnrelatedRouteDoesNotClearUnplugPause() {
        var gate = PlaybackGate()
        XCTAssertTrue(gate.userStartedPlay())
        gate.markPlaying()
        XCTAssertFalse(gate.noteRoute(.external))
        XCTAssertTrue(gate.noteRoute(.builtIn))
        XCTAssertEqual(gate.phase, .pausedByRoute)
        XCTAssertFalse(gate.noteRoute(.builtIn))
        XCTAssertEqual(gate.phase, .pausedByRoute)
        XCTAssertFalse(gate.noteRoute(.external))
        XCTAssertEqual(gate.phase, .pausedByRoute)
        XCTAssertFalse(gate.allowsReopen(engineRunning: false))
    }

    func testInFlightPlayLosesToUnplug() {
        var gate = PlaybackGate()
        XCTAssertTrue(gate.userStartedPlay())
        XCTAssertEqual(gate.phase, .starting)
        XCTAssertFalse(gate.noteRoute(.external))
        XCTAssertTrue(gate.noteRoute(.builtIn))
        XCTAssertEqual(gate.phase, .pausedByRoute)
        XCTAssertFalse(gate.allowsReopen(engineRunning: false))
        XCTAssertFalse(gate.allowsDecoderResume(outputOpened: true))
        XCTAssertTrue(gate.keepsDecoderPaused)
    }

    func testResumeRequiresOpenedOutput() {
        var gate = PlaybackGate()
        XCTAssertTrue(gate.userStartedPlay())
        XCTAssertFalse(gate.allowsDecoderResume(outputOpened: false))
        XCTAssertTrue(gate.allowsDecoderResume(outputOpened: true))
        gate.noteReopenFailure()
        XCTAssertFalse(gate.allowsDecoderResume(outputOpened: false))
        XCTAssertEqual(gate.phase, .starting)
        XCTAssertTrue(gate.wantsPlayback)
    }

    func testInterruptionResumeUsesGateState() {
        var gate = PlaybackGate()
        gate.userStartedPlay()
        gate.markPlaying()
        gate.interruptionBegan()
        XCTAssertFalse(gate.allowsReopen(engineRunning: false))
        XCTAssertTrue(gate.interruptionEnded(shouldResume: true))
        XCTAssertEqual(gate.phase, .starting)
        XCTAssertTrue(gate.allowsDecoderResume(outputOpened: true))
        gate.markPlaying()
        XCTAssertEqual(gate.phase, .playing)

        gate.interruptionBegan()
        XCTAssertFalse(gate.interruptionEnded(shouldResume: false))
        XCTAssertEqual(gate.phase, .pausedAfterInterruption)
        XCTAssertFalse(gate.allowsReopen(engineRunning: false))

        var idle = PlaybackGate()
        idle.interruptionBegan()
        XCTAssertFalse(idle.interruptionEnded(shouldResume: true))
        XCTAssertEqual(idle.phase, .idle)
    }

    func testInterruptedStartResumesFromGateNotDecoderFlag() {
        var gate = PlaybackGate()
        XCTAssertTrue(gate.userStartedPlay())
        XCTAssertEqual(gate.phase, .starting)
        gate.interruptionBegan()
        XCTAssertTrue(gate.interruptionEnded(shouldResume: true))
        XCTAssertEqual(gate.phase, .starting)
        XCTAssertTrue(gate.wantsPlayback)

        var paused = PlaybackGate()
        paused.userPaused()
        paused.interruptionBegan()
        XCTAssertFalse(paused.interruptionEnded(shouldResume: true))
        XCTAssertEqual(paused.phase, .pausedByUser)
        XCTAssertFalse(paused.wantsPlayback)
    }

    func testFailedInterruptionResumeStaysRecoverable() {
        var gate = PlaybackGate()
        gate.userStartedPlay()
        gate.markPlaying()
        gate.interruptionBegan()
        XCTAssertTrue(gate.interruptionEnded(shouldResume: true))
        XCTAssertEqual(gate.phase, .starting)
        gate.noteReopenFailure()
        XCTAssertEqual(gate.phase, .starting)
        XCTAssertTrue(gate.allowsReopen(engineRunning: false))
        XCTAssertTrue(gate.allowsDecoderResume(outputOpened: true))
        gate.markPlaying()
        XCTAssertEqual(gate.phase, .playing)
    }

    func testUserPauseDuringInterruptionCancelsResume() {
        var gate = PlaybackGate()
        gate.userStartedPlay()
        gate.markPlaying()
        gate.interruptionBegan()
        gate.userPaused()
        XCTAssertFalse(gate.interruptionEnded(shouldResume: true))
        XCTAssertEqual(gate.phase, .pausedByUser)
        XCTAssertFalse(gate.allowsReopen(engineRunning: false))
        XCTAssertFalse(gate.wantsPlayback)
    }

    func testPauseCommandKeepsUnplugHold() {
        var gate = PlaybackGate()
        gate.enterRoutePause()
        gate.userPaused()
        XCTAssertEqual(gate.phase, .pausedByRoute)
        XCTAssertEqual(gate.userSkippedTrack(), .stayPaused)
        XCTAssertEqual(gate.phase, .pausedByRoute)
        XCTAssertFalse(gate.allowsReopen(engineRunning: false))
    }

    func testSkipWithoutOutputStaysRecoverable() {
        var gate = PlaybackGate()
        gate.userPaused()
        XCTAssertEqual(gate.userSkippedTrack(), .play)
        XCTAssertEqual(gate.phase, .starting)
        XCTAssertTrue(gate.allowsReopen(engineRunning: false))
        gate.noteReopenFailure()
        XCTAssertEqual(gate.phase, .starting)
        XCTAssertTrue(gate.wantsPlayback)
        XCTAssertTrue(gate.allowsDecoderResume(outputOpened: true))
        gate.markPlaying()
        XCTAssertEqual(gate.phase, .playing)
    }

    func testPlayDuringInterruptionIsRejected() {
        var gate = PlaybackGate()
        gate.interruptionBegan()
        XCTAssertFalse(gate.userStartedPlay())
        XCTAssertTrue(gate.isInterrupted)
    }

    func testSkipAfterUnplugStaysPaused() {
        var gate = PlaybackGate()
        gate.enterRoutePause()
        XCTAssertEqual(gate.userSkippedTrack(), .stayPaused)
        XCTAssertEqual(gate.phase, .pausedByRoute)
        XCTAssertTrue(gate.seekKeepsPause())
    }

    func testSkipAfterUserPauseStartsPlayback() {
        var gate = PlaybackGate()
        gate.userPaused()
        XCTAssertEqual(gate.userSkippedTrack(), .play)
        XCTAssertEqual(gate.phase, .starting)
        XCTAssertTrue(gate.allowsReopen(engineRunning: false))
        gate.markPlaying()
        XCTAssertEqual(gate.phase, .playing)
    }

    func testRetriesAreBounded() {
        var gate = PlaybackGate()
        gate.userStartedPlay()
        gate.markPlaying()
        for _ in 0..<PlaybackGate.maxRetries {
            XCTAssertTrue(gate.allowsReopen(engineRunning: false))
            gate.noteReopenFailure()
        }
        XCTAssertFalse(gate.allowsReopen(engineRunning: false))
        XCTAssertTrue(gate.allowsReopen(engineRunning: true))
    }

    func testGateIsPlayingOnlyAfterResume() {
        var gate = PlaybackGate()
        XCTAssertTrue(gate.userStartedPlay())
        XCTAssertEqual(gate.phase, .starting)
        XCTAssertFalse(gate.phase == .playing)
        gate.markPlaying()
        XCTAssertEqual(gate.phase, .playing)
    }

    func testFailedStartCanRetryAfterBudgetExhausted() {
        var gate = PlaybackGate()
        XCTAssertTrue(gate.userStartedPlay())
        for _ in 0..<PlaybackGate.maxRetries {
            gate.noteReopenFailure()
        }
        XCTAssertEqual(gate.phase, .starting)
        XCTAssertFalse(gate.allowsReopen(engineRunning: false))
        XCTAssertTrue(gate.userStartedPlay())
        XCTAssertEqual(gate.retries, 0)
        XCTAssertTrue(gate.allowsReopen(engineRunning: false))
        XCTAssertTrue(gate.allowsDecoderResume(outputOpened: true))
    }
}

final class TrackLoadLockTests: XCTestCase {
    func testLaterLoadKeepsLockWhenEarlierLoadFinishes() {
        var lock = TrackLoadLock()
        let first = lock.begin()
        let second = lock.begin()
        XCTAssertTrue(lock.inFlight)
        XCTAssertFalse(lock.finish(first))
        XCTAssertTrue(lock.inFlight)
        XCTAssertTrue(lock.finish(second))
        XCTAssertFalse(lock.inFlight)
    }

    func testCurrentLoadReleasesItsOwnLock() {
        var lock = TrackLoadLock()
        let load = lock.begin()
        XCTAssertTrue(lock.inFlight)
        XCTAssertTrue(lock.finish(load))
        XCTAssertFalse(lock.inFlight)
        XCTAssertFalse(lock.finish(load))
    }

    func testLoadInFlightBlocksLibraryChanges() {
        var lock = TrackLoadLock()
        XCTAssertFalse(lock.inFlight)
        _ = lock.begin()
        XCTAssertTrue(lock.inFlight)
    }
}

final class PendingTrackStartTests: XCTestCase {
    func testFailedLibraryPlayKeepsSelectedIndexForRetry() {
        var pending = PendingTrackStart()
        pending.select(4)
        XCTAssertEqual(pending.index, 4)
    }

    func testSuccessfulPlayOrSkipClearsPendingIndex() {
        var pending = PendingTrackStart()
        pending.select(2)
        pending.clear()
        XCTAssertNil(pending.index)
    }
}
