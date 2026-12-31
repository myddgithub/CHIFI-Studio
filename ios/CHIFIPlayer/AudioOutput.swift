import AVFoundation

struct OutputRoute: Equatable {
    var deviceName: String
    var portLabel: String
    var usbAudio: Bool
    var sessionRate: Double
}

final class AudioOutput {
    private let engine = AVAudioEngine()
    private var source: AVAudioSourceNode?
    private var startedRate: Double = 0
    private var silentTimer: Timer?
    private var silentRate: Double = 0
    /// Interleaved stereo scratch used only on the audio render thread.
    private var scratch = [Float](repeating: 0, count: 16_384 * 2)

    func currentRoute() -> OutputRoute {
        let session = AVAudioSession.sharedInstance()
        let outputs = session.currentRoute.outputs
        if let usb = outputs.first(where: { $0.portType == .usbAudio }) {
            return OutputRoute(
                deviceName: usb.portName.isEmpty ? "USB 音频" : usb.portName,
                portLabel: "USB-C 转接头",
                usbAudio: true,
                sessionRate: session.sampleRate
            )
        }
        if let output = outputs.first {
            // Some USB-C DACs and headphone amps (for example the
            // CX31993+MAX97220) are reported by iOS as wired headphones
            // rather than as the `.usbAudio` port type. They are still a
            // digital output that can honour a preferred sample rate, so
            // treat wired headphone/headset outputs as rate-capable too.
            let rateCapable = output.portType == .usbAudio
                || output.portType == .headphones
                || output.portType == .headsetMic
                || output.portType == .lineOut
            return OutputRoute(
                deviceName: output.portName.isEmpty ? output.portType.rawValue : output.portName,
                portLabel: label(for: output.portType),
                usbAudio: rateCapable,
                sessionRate: session.sampleRate
            )
        }
        return OutputRoute(
            deviceName: "系统输出",
            portLabel: "未连接",
            usbAudio: false,
            sessionRate: session.sampleRate
        )
    }

    var isRunning: Bool {
        #if targetEnvironment(simulator)
        silentTimer != nil
        #else
        engine.isRunning
        #endif
    }

    /// Rate the engine last opened. Zero until the first successful start.
    var openedRate: Double { startedRate }

    /// Silence the mixer while a rate switch is in flight. The decoder may
    /// still hold PCM produced for the previous rate; muting guarantees that
    /// buffer is never rendered at the new hardware rate.
    func setMuted(_ muted: Bool) {
        #if !targetEnvironment(simulator)
        engine.mainMixerNode.outputVolume = muted ? 0 : 1
        #endif
    }

    /// Ask iOS for `requestedRate` on a USB DAC, then start at the rate the
    /// session actually opened. Speaker and Bluetooth ignore the request.
    /// `started` is false when the engine could not be opened after a retry.
    /// `rate` is the rate `start` actually opened, including after a retry.
    func apply(requestedRate: Double, usbAudio: Bool) -> (rate: Double, started: Bool) {
        let session = AVAudioSession.sharedInstance()
        if usbAudio, requestedRate > 0 {
            try? session.setPreferredSampleRate(requestedRate)
        }
        try? session.setActive(true)
        var started = start(sampleRate: requestedRate)
        if !started {
            started = start(sampleRate: requestedRate)
        }
        let opened = startedRate > 0 ? startedRate : (session.sampleRate > 0 ? session.sampleRate : 48_000)
        return (opened, started)
    }

    func stop() {
        #if targetEnvironment(simulator)
        silentTimer?.invalidate()
        silentTimer = nil
        #else
        engine.stop()
        #endif
    }

    func start(sampleRate: Double) -> Bool {
        let sessionRate = AVAudioSession.sharedInstance().sampleRate
        let rate = sessionRate > 0 ? sessionRate : (sampleRate > 0 ? sampleRate : 48_000)
        #if targetEnvironment(simulator)
        // This simulator host exposes only a virtual output device, and
        // RemoteIO initialize aborts after its RPC timeout. Pull decoded
        // frames on a timer so the clock, lyrics and DSP still run.
        startSilentClock(sampleRate: rate)
        startedRate = rate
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
        if silentTimer != nil, abs(silentRate - sampleRate) < 1 {
            return
        }
        silentTimer?.invalidate()
        silentTimer = nil
        silentRate = sampleRate
        let frames = 1024
        silentTimer = Timer.scheduledTimer(withTimeInterval: Double(frames) / sampleRate, repeats: true) { _ in
            var scratch = [Float](repeating: 0, count: frames * 2)
            scratch.withUnsafeMutableBufferPointer { buffer in
                chifi_render(buffer.baseAddress, UInt32(frames))
            }
        }
    }

    private func label(for port: AVAudioSession.Port) -> String {
        switch port {
        case .usbAudio: return "USB-C 转接头"
        case .bluetoothA2DP, .bluetoothHFP, .bluetoothLE: return "蓝牙"
        case .headphones, .headsetMic: return "耳机"
        case .builtInSpeaker: return "手机喇叭"
        case .builtInReceiver: return "听筒"
        case .airPlay: return "AirPlay"
        case .carAudio: return "车载"
        default: return port.rawValue
        }
    }
}
