use chifi_ios_engine::decode_local_preview;
use std::fs::File;
use std::io::Write;

#[test]
fn decodes_a_short_wav() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tone.wav");
    write_wav(&path, 48_000, 4_800);
    let (rate, frames) = decode_local_preview(path.to_str().unwrap(), "1").unwrap();
    assert_eq!(rate, 48_000);
    assert!(frames > 1_000, "decoded {frames} frames");
}

fn write_wav(path: &std::path::Path, rate: u32, frames: u32) {
    let mut data = Vec::new();
    for i in 0..frames {
        let sample = ((i as f32 / rate as f32) * 440.0 * std::f32::consts::TAU).sin();
        let pcm = (sample * 16_000.0) as i16;
        data.extend_from_slice(&pcm.to_le_bytes());
        data.extend_from_slice(&pcm.to_le_bytes());
    }
    let mut file = File::create(path).unwrap();
    let data_len = data.len() as u32;
    file.write_all(b"RIFF").unwrap();
    file.write_all(&(36 + data_len).to_le_bytes()).unwrap();
    file.write_all(b"WAVEfmt ").unwrap();
    file.write_all(&16u32.to_le_bytes()).unwrap();
    file.write_all(&1u16.to_le_bytes()).unwrap();
    file.write_all(&2u16.to_le_bytes()).unwrap();
    file.write_all(&rate.to_le_bytes()).unwrap();
    file.write_all(&(rate * 4).to_le_bytes()).unwrap();
    file.write_all(&4u16.to_le_bytes()).unwrap();
    file.write_all(&16u16.to_le_bytes()).unwrap();
    file.write_all(b"data").unwrap();
    file.write_all(&data_len.to_le_bytes()).unwrap();
    file.write_all(&data).unwrap();
}
