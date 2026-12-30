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
        gate.playSucceeded()
        XCTAssertFalse(gate.noteRoute(.external))
        XCTAssertTrue(gate.noteRoute(.builtIn))
        XCTAssertEqual(gate.phase, .pausedByRoute)
        XCTAssertFalse(gate.allowsReopen(engineRunning: false))
    }

    func testUnrelatedRouteDoesNotClearUnplugPause() {
        var gate = PlaybackGate()
        XCTAssertTrue(gate.userStartedPlay())
        gate.playSucceeded()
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
    }

    func testInterruptionUsesDecoderPlayingFlag() {
        var gate = PlaybackGate()
        gate.userStartedPlay()
        gate.playSucceeded()
        gate.interruptionBegan(decoderPlaying: true)
        XCTAssertFalse(gate.allowsReopen(engineRunning: false))
        XCTAssertTrue(gate.interruptionEnded(shouldResume: true))
        XCTAssertEqual(gate.phase, .playing)

        gate.interruptionBegan(decoderPlaying: true)
        XCTAssertFalse(gate.interruptionEnded(shouldResume: false))
        XCTAssertEqual(gate.phase, .pausedAfterInterruption)
        XCTAssertFalse(gate.allowsReopen(engineRunning: false))

        var idle = PlaybackGate()
        idle.interruptionBegan(decoderPlaying: false)
        XCTAssertFalse(idle.interruptionEnded(shouldResume: true))
        XCTAssertEqual(idle.phase, .idle)
    }

    func testPlayDuringInterruptionIsRejected() {
        var gate = PlaybackGate()
        gate.interruptionBegan(decoderPlaying: false)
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
        XCTAssertEqual(gate.phase, .playing)
        XCTAssertTrue(gate.allowsReopen(engineRunning: false))
    }

    func testRetriesAreBounded() {
        var gate = PlaybackGate()
        gate.userStartedPlay()
        gate.playSucceeded()
        for _ in 0..<PlaybackGate.maxRetries {
            XCTAssertTrue(gate.allowsReopen(engineRunning: false))
            gate.noteReopenFailure()
        }
        XCTAssertFalse(gate.allowsReopen(engineRunning: false))
        XCTAssertTrue(gate.allowsReopen(engineRunning: true))
    }
}
