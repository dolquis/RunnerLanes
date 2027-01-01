use clap::Parser;
use proptest::prelude::*;
use runnerlanes_planner::{plan, Host, Inventory, Route, Target};
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Parser, Serialize, Deserialize, PartialEq, Debug)]
struct Options {
    #[arg(long)]
    jobs: u8,
}

#[test]
fn arguments_and_json_request_without_sending() {
    let opts = Options::try_parse_from(["demo", "--jobs", "3"]).unwrap();
    let request = reqwest::blocking::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
        .post("https://example.invalid/")
        .json(&opts)
        .build()
        .unwrap();
    let bytes = request.body().unwrap().as_bytes().unwrap();
    assert_eq!(serde_json::from_slice::<Options>(bytes).unwrap(), opts);
}

#[tokio::test]
async fn shutdown_signal() {
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let worker = tokio::spawn(async move {
        stopped.await.unwrap();
        tracing::debug!("stopped");
    });
    stop.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(2), worker)
        .await
        .unwrap()
        .unwrap();
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn tray_identifier_without_creating_ui() {
    let id = tray_icon::TrayIconId::new("example");
    assert_eq!(id.as_ref(), "example");
}

proptest! {
    #[test]
    fn guest_and_native_share_one_slot(guest in prop::collection::vec(any::<bool>(), 0..32)) {
        let targets = [Target::WindowsX64, Target::LinuxX64];
        let jobs: Vec<_> = guest.iter().map(|&g| targets[usize::from(g)]).collect();
        let hosts = [Host { id: "demo", available: &targets }];
        let result = plan(&jobs, Inventory::Trusted(&hosts));
        prop_assert_eq!(result.len(), jobs.len());
        let local = result.iter().filter(|r| **r == Route::Local("demo")).count();
        prop_assert_eq!(local, usize::from(!jobs.is_empty()));
    }
}
