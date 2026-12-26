use chifi_ios_engine::Player;
use chifi_ios_engine::smb_probe::NasConfig;

fn main() {
    let mut player = Player::new();
    player
        .connect(NasConfig {
            host: "127.0.0.1:4445".into(),
            share: "Music".into(),
            username: String::new(),
            password: String::new(),
            root: String::new(),
        })
        .expect("connect");
    println!("{}", player.list_json("Album").expect("list"));
    println!("{}", player.scan("Album").expect("scan"));
    player.play_index(0).expect("play");
    std::thread::sleep(std::time::Duration::from_millis(800));
    println!("{}", serde_json::to_string(&player.status()).unwrap());
    player.stop();
}
