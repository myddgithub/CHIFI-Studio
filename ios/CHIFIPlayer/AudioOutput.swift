import AVFoundation

final class AudioOutput {
    private let engine = AVAudioEngine()
    private var source: AVAudioSourceNode?
    private var startedRate: Double = 0
    private var silentTimer: Timer?

    func start(sampleRate: Double) -> Bool {
        let rate = sampleRate > 0 ? sampleRate : 48_000
        #if targetEnvironment(simulator)
        // This simulator host exposes only a virtual output device, and
        // RemoteIO initialize aborts after its RPC timeout. Pull decoded
        // frames on a timer so the clock, lyrics and DSP still run.
        startSilentClock(sampleRate: rate)
        return true
        #else
        if engine.isRunning && abs(startedRate - rate) < 1 {
            return true
        }
        engine.stop()
        if let source {
            engine.detach(source)
        }
        guard let format = AVAudioFormat(
            commonFormat: .pcmFormatFloat32,
            sampleRate: rate,
            channels: 2,
            interleaved: true
        ) else {
            return false
        }
        let node = AVAudioSourceNode(format: format) { _, _, frameCount, audioBufferList -> OSStatus in
            let buffers = UnsafeMutableAudioBufferListPointer(audioBufferList)
            guard let data = buffers.first?.mData else { return noErr }
            chifi_render(data.assumingMemoryBound(to: Float.self), frameCount)
            return noErr
        }
        engine.attach(node)
        engine.connect(node, to: engine.mainMixerNode, format: format)
        do {
            try engine.start()
            source = node
            startedRate = rate
            return true
        } catch {
            return false
        }
        #endif
    }

    private func startSilentClock(sampleRate: Double) {
        guard silentTimer == nil else { return }
        let frames = 1024
        silentTimer = Timer.scheduledTimer(withTimeInterval: Double(frames) / sampleRate, repeats: true) { _ in
            var scratch = [Float](repeating: 0, count: frames * 2)
            scratch.withUnsafeMutableBufferPointer { buffer in
                chifi_render(buffer.baseAddress, UInt32(frames))
            }
        }
    }
}
