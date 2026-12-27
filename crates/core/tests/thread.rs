//! На Android о смене сети сообщает поток Java: среды tokio на нём нет.
#![cfg(not(target_os = "android"))]

mod home;
mod relay;

use home::{App, befriend};
use relay::Relay;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn network_change_is_told_from_a_foreign_thread() {
    let relay = Relay::start().await;
    let mut anna = App::new("Анна", &[&relay]).await;
    let mut boris = App::new("Борис", &[&relay]).await;
    let (anna_id, boris_id) = befriend(&anna, &boris).await;
    anna.say(&boris_id, "до").await;
    boris.hears(&anna_id, "до").await;
    for _ in 0..3 {
        let core = anna.core.clone();
        // Всё это система зовёт из своих потоков: смена сети, уход окна, звук уведомления.
        let told = std::thread::spawn(move || {
            core.network_changed();
            core.view(None).unwrap();
            core.play(p2c_core::Cue::Message);
            core.state();
        });
        assert!(told.join().is_ok(), "чужой поток роняет приложение");
    }
    boris.say(&anna_id, "после").await;
    anna.hears(&boris_id, "после").await;
    anna.close();
    boris.close();
}
