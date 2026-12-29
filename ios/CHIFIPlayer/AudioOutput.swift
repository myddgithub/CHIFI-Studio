import AVFoundation

final class AudioOutput {
    private let engine = AVAudioEngine()
    private var source: AVAudioSourceNode?
    private var startedRate: Double = 0
    private var silentTimer: Timer?
    /// Interleaved stereo scratch used only on the audio render thread.
    private var scratch = [Float](repeating: 0, count: 16_384 * 2)

    func start(sampleRate: Double) -> Bool {
        let sessionRate = AVAudioSession.sharedInstance().sampleRate
        let rate = sessionRate > 0 ? sessionRate : (sampleRate > 0 ? sampleRate : 48_000)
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
            self.source = nil
        }
        // AVAudioEngine connections require the canonical non-interleaved
        // Float32 format. An interleaved format makes setFormat fail with
        // kAudioUnitErr_FormatNotSupported (-10868) and aborts the app.
        guard let format = AVAudioFormat(
            commonFormat: .pcmFormatFloat32,
            sampleRate: rate,
            channels: 2,
            interleaved: false
        ) else {
            return false
        }
        let node = AVAudioSourceNode(format: format) { [weak self] _, _, frameCount, audioBufferList -> OSStatus in
            guard let self else { return noErr }
            self.render(frameCount: frameCount, audioBufferList: audioBufferList)
            return noErr
        }
        engine.attach(node)
        engine.connect(node, to: engine.mainMixerNode, format: format)
        engine.prepare()
        do {
            try engine.start()
            source = node
            startedRate = rate
            return true
        } catch {
            engine.detach(node)
            return false
        }
        #endif
    }

    private func render(frameCount: AVAudioFrameCount, audioBufferList: UnsafeMutablePointer<AudioBufferList>) {
        let buffers = UnsafeMutableAudioBufferListPointer(audioBufferList)
        let frames = Int(frameCount)
        guard frames > 0 else { return }
        let needed = frames * 2
        if scratch.count < needed {
            scratch = [Float](repeating: 0, count: needed)
        }
        scratch.withUnsafeMutableBufferPointer { src in
            guard let base = src.baseAddress else { return }
            chifi_render(base, frameCount)
            if buffers.count >= 2,
               let left = buffers[0].mData?.assumingMemoryBound(to: Float.self),
               let right = buffers[1].mData?.assumingMemoryBound(to: Float.self) {
                for i in 0..<frames {
                    left[i] = base[i * 2]
                    right[i] = base[i * 2 + 1]
                }
                buffers[0].mDataByteSize = frameCount * UInt32(MemoryLayout<Float>.size)
                buffers[1].mDataByteSize = frameCount * UInt32(MemoryLayout<Float>.size)
            } else if let data = buffers.first?.mData?.assumingMemoryBound(to: Float.self) {
                data.update(from: base, count: needed)
            }
        }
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
