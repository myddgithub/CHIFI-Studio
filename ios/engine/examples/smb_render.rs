use chifi_ios_engine::smb_probe::NasConfig;
use chifi_ios_engine::Player;
use std::time::{Duration, Instant};

fn main() {
    let mut player = Player::new();
    player.use_manual_output(48_000);
    player
        .connect(NasConfig {
            host: "127.0.0.1:4445".into(),
            share: "Music".into(),
            username: String::new(),
            password: String::new(),
            root: String::new(),
        })
        .expect("connect");
    let library = player.scan("Album").expect("scan");
    println!("library {library}");
    let tracks: Vec<serde_json::Value> = serde_json::from_str(&library).expect("library json");
    let index = tracks
        .iter()
        .position(|track| track.get("title").and_then(|v| v.as_str()) == Some("tone"))
        .expect("tone track");
    player.play_index(index).expect("play");
    let start = Instant::now();
    let mut buf = vec![0.0f32; 2048];
    let mut last_title = String::new();
    let mut saw_progress = false;
    while start.elapsed() < Duration::from_secs(6) {
        let shared = player.shared();
        chifi_ios_engine::render_for_test(&mut buf, &shared);
        std::thread::sleep(Duration::from_millis(20));
        player.poll_advance();
        let status = player.status();
        if status.title != last_title || start.elapsed().as_millis() % 500 < 25 {
            println!(
                "{:.2}s {} {:.2}/{:.2} playing={} lyric={}",
                start.elapsed().as_secs_f64(),
                status.title,
                status.position_secs,
                status.duration_secs,
                status.playing,
                status.lyric
            );
            last_title = status.title.clone();
        }
        if status.title == "tone" && status.position_secs > 0.4 {
            saw_progress = true;
        }
        if saw_progress && status.title != "tone" && start.elapsed() < Duration::from_secs(2) {
            panic!("advanced away from tone before the track finished: {}", status.title);
        }
    }
    if !saw_progress {
        panic!("tone clock did not advance");
    }
}
