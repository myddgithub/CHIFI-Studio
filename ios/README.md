# CHIFI iPhone 播放器

这是 CHIFI Studio 的手机播放器。拾韵、分轨、对齐仍留在桌面版。音乐留在 NAS 上，手机通过 SMB 读取，不把曲库存到手机里。

## 能做什么

- 连接 NAS 的 SMB 共享，浏览文件夹并扫描曲库
- 直接播放常见格式，以及 SACD ISO、DSF、DFF
- CUE 分轨、歌词、音量、十段均衡、ReplayGain。逐字时间戳（`<mm:ss.xx>` 和行内 `[mm:ss.xx]`）不会显示成时间，播放时按词高亮
- 后台播放和锁屏控制
- 输出走手机喇叭和蓝牙。设置里的「USB-C 转接头 / 耳放」可在接上 USB 解码器时跟随源采样率或使用固定速率，最高 192 kHz；超过上限的曲目会降采样。界面显示当前设备和实际打开的输出速率。iOS 不能独占输出，也不能保证转接头一定打开所请求的速率。拔掉耳机或转接头时会暂停，避免声音改从手机喇叭播出
- 模拟器如果打不开系统音频输出，播放时钟、歌词和均衡仍会继续走，只是没有声音。真机走 AVAudioEngine

DSD64 会转成 88.2 kHz PCM。更高的 DSD 速率会先收到 88.2 kHz 再播放。WMA 使用 `karbon-audio` 的 LGPL 解码。

这一版不做 UPnP、投送、独占输出和 DoP。

## 构建

需要 Rust、Xcode 和 XcodeGen。

```bash
./ios/build-sim.sh
```

模拟器安装包在 `ios/build/Build/Products/Debug-iphonesimulator/CHIFIPlayer.app`。

真机需要自己的签名，并把引擎换成 `aarch64-apple-ios`：

```bash
cd ios/engine
cargo build --release --target aarch64-apple-ios
```

然后在 Xcode 里把 `CHIFI_ENGINE_LIB` 指到 `ios/engine/target/aarch64-apple-ios/release`。
