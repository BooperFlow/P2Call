//! База дома у друга: настоящий сервер P2Call Media, дорога до него и всё, что с ним бывает.
//!
//! `P2CALL_MEDIA_PROGRAM` — программа сервера. Без неё проверки пропускаются.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use p2c_core::*;
use serde_json::{Value, json};
use tokio::time::sleep;

const PASSWORD: &str = "верный пароль 1";

struct Server {
    program: String,
    dir: PathBuf,
    child: Child,
}

impl Server {
    fn start(program: &str, dir: PathBuf) -> Self {
        let child = Self::launch(program, &dir);
        Self { program: program.to_owned(), dir, child }
    }

    fn launch(program: &str, dir: &Path) -> Child {
        let mut command = Command::new(program);
        command.arg("serve").env("P2CALL_MEDIA_DIR", dir).env("P2CALL_MEDIA_TEST", "private");
        command.stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap()
    }

    async fn ask(&self, path: &str, body: Option<Value>) -> Value {
        let end = Instant::now() + Duration::from_secs(15);
        loop {
            let door = std::fs::read(self.dir.join("panel.json")).unwrap_or_default();
            if let Ok(door) = serde_json::from_slice::<Value>(&door) {
                let text = |name: &str| door[name].as_str().unwrap().to_owned();
                if let Ok(answer) = send(&text("address"), &text("token"), path, body.as_ref()) {
                    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
                    assert!(head.starts_with("HTTP/1.0 200"), "{path}: {answer}");
                    return serde_json::from_str(body).unwrap();
                }
            }
            assert!(Instant::now() < end, "панель не отвечает");
            sleep(Duration::from_millis(100)).await;
        }
    }

    /// Просьба с файлом: туда или обратно.
    fn raw(&self, method: &str, path: &str, body: &[u8]) -> Vec<u8> {
        let door = std::fs::read(self.dir.join("panel.json")).unwrap();
        let door: Value = serde_json::from_slice(&door).unwrap();
        let (address, token) = (door["address"].as_str().unwrap(), door["token"].as_str().unwrap());
        let mut wire = TcpStream::connect(address).unwrap();
        let long = body.len();
        write!(
            wire,
            "{method} /api/{path} HTTP/1.0\r\nHost: {address}\r\nAuthorization: Bearer {token}\r\n\
             Content-Length: {long}\r\n\r\n"
        )
        .unwrap();
        wire.write_all(body).unwrap();
        let mut answer = Vec::new();
        wire.read_to_end(&mut answer).unwrap();
        assert!(
            answer.starts_with(b"HTTP/1.0 200"),
            "{path}: {}",
            String::from_utf8_lossy(&answer)
        );
        let end = answer.windows(4).position(|four| four == b"\r\n\r\n").unwrap();
        answer.split_off(end + 4)
    }

    async fn code(&self) -> String {
        let state = self.ask("state", None).await;
        state["base"]["text"].as_str().expect("кода нет").to_owned()
    }

    async fn restart(&mut self) {
        self.stop();
        self.child = Self::launch(&self.program, &self.dir);
        self.ask("state", None).await;
    }

    fn stop(&mut self) {
        let _ = (self.child.kill(), self.child.wait());
        let _ = std::fs::remove_file(self.dir.join("panel.json"));
    }
}

fn send(address: &str, token: &str, path: &str, body: Option<&Value>) -> std::io::Result<String> {
    let mut wire = TcpStream::connect(address)?;
    let method = if body.is_some() { "POST" } else { "GET" };
    let body = body.map(Value::to_string).unwrap_or_default();
    let long = body.len();
    write!(
        wire,
        "{method} /api/{path} HTTP/1.0\r\nHost: {address}\r\nAuthorization: Bearer {token}\r\n\
         Content-Length: {long}\r\n\r\n{body}"
    )?;
    let mut answer = String::new();
    wire.read_to_string(&mut answer)?;
    Ok(answer)
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = (self.child.kill(), self.child.wait());
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("p2call-{name}-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn app(dir: PathBuf) -> Arc<Core> {
    let options = Options { nodes: Vec::new(), ..Options::new(dir, Guard::File) };
    Core::new(options, Box::new(|_| {})).unwrap()
}

fn online(core: &Core, base: &str) -> bool {
    core.state().bases.iter().any(|known| known.id == base && known.online)
}

async fn until(what: &str, seconds: u64, check: impl Fn() -> bool) -> Duration {
    let start = Instant::now();
    while !check() {
        assert!(start.elapsed() < Duration::from_secs(seconds), "не дождались: {what}");
        sleep(Duration::from_millis(50)).await;
    }
    start.elapsed()
}

#[tokio::test(flavor = "multi_thread")]
async fn base_at_home_survives_restarts_and_a_new_code() {
    let Ok(program) = std::env::var("P2CALL_MEDIA_PROGRAM") else {
        eprintln!("пропущено: нет P2CALL_MEDIA_PROGRAM");
        return;
    };
    let (dir, port) = (folder("base"), 20_000 + (uuid::Uuid::new_v4().as_u128() % 20_000) as u16);
    let config = json!({ "port": port, "min": port + 1, "max": port + 50 }).to_string();
    std::fs::write(dir.join("config.json"), config).unwrap();
    let filter = tracing_subscriber::EnvFilter::from_default_env();
    let _ = tracing_subscriber::fmt().with_env_filter(filter).with_test_writer().try_init();
    let mut server = Server::start(&program, dir);
    server.ask("base/power", Some(json!({ "on": true }))).await;
    server.ask("base/settings", Some(json!({ "title": "Друзья" }))).await;
    let code = server.code().await;

    let dir = folder("home");
    let alice = app(dir.clone());
    let base = alice.add_base(&code).await.unwrap();
    assert!(base.starts_with("p2call-"), "{base}");
    assert_eq!(alice.state().bases[0].title.as_deref(), Some("Друзья"));
    alice.sign_up(&base, "alice", PASSWORD).await.unwrap();
    until("связь", 10, || online(&alice, &base)).await;

    // Программу перезапустили: приложение возвращается само.
    server.restart().await;
    until("обрыв замечен", 40, || !online(&alice, &base)).await;
    println!("вернулись за {:?}", until("связь снова", 40, || online(&alice, &base)).await);

    // Новый код: по прежнему не войти, а с новым всё на месте.
    server.ask("base/renew", Some(json!({}))).await;
    let bob = app(folder("home"));
    let refused = bob.add_base(&code).await.unwrap_err();
    assert!(explain(&refused).contains("больше не действует"), "{}", explain(&refused));
    let fresh = server.code().await;
    assert_ne!(code, fresh);
    assert_eq!(alice.add_base(&fresh).await.unwrap(), base);
    until("связь с новым кодом", 30, || online(&alice, &base)).await;

    // Забыл пароль: владелец даёт временный.
    let id = server.ask("state", None).await["base"]["people"][0]["id"].clone();
    let path = format!("base/reset/{}", id.as_str().unwrap());
    let temporary = server.ask(&path, Some(json!({}))).await["password"].clone();
    until("вышли", 30, || !online(&alice, &base)).await;
    let temporary = temporary.as_str().unwrap();
    assert!(alice.sign_in(&base, "alice", PASSWORD, false).await.is_err());
    alice.sign_in(&base, "alice", temporary, false).await.unwrap();

    // Новых больше не пускают.
    server.ask("base/settings", Some(json!({ "closed": true }))).await;
    bob.add_base(&fresh).await.unwrap();
    assert!(bob.sign_up(&base, "bob", PASSWORD).await.is_err());

    // База переехала на другое устройство: приложения находят её по прежнему коду.
    until("связь перед переездом", 30, || online(&alice, &base)).await;
    let copy = server.raw("GET", "base/copy", &[]);
    let config = std::fs::read(server.dir.join("config.json")).unwrap();
    let mut config: Value = serde_json::from_slice(&config).unwrap();
    server.stop();
    for name in ["links", "base", "base_title", "base_closed"] {
        config.as_object_mut().unwrap().remove(name);
    }
    let moved = folder("moved");
    std::fs::write(moved.join("config.json"), config.to_string()).unwrap();
    let mut server = Server::start(&program, moved);
    server.ask("state", None).await;
    server.raw("POST", "base/restore", &copy);
    assert_eq!(server.code().await, fresh);
    until("связь оборвалась", 60, || !online(&alice, &base)).await;
    println!("нашли за {:?}", until("связь после переезда", 60, || online(&alice, &base)).await);

    // Сервер выключен: понятный ответ, а не вечное ожидание.
    server.stop();
    let start = Instant::now();
    let silent = app(folder("home")).add_base(&fresh).await.unwrap_err();
    assert!(explain(&silent).contains("не отвечает"), "{}", explain(&silent));
    assert!(start.elapsed() < Duration::from_secs(40), "{:?}", start.elapsed());
    let _ = std::fs::remove_dir_all(dir);
}
