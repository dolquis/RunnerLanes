use runnerlanes_planner::{plan, Host, Inventory, Target::*};

fn main() {
    let jobs = [MacArm64, LinuxArm64, WindowsX64, LinuxX64];
    let hosts = [
        Host {
            id: "laptop",
            available: &[MacArm64, LinuxArm64],
        },
        Host {
            id: "mini",
            available: &[MacArm64],
        },
        Host {
            id: "tower",
            available: &[WindowsX64, LinuxX64],
        },
    ];
    let routes = plan(&jobs, Inventory::Trusted(&hosts));
    for (job, route) in jobs.iter().zip(routes) {
        println!("{job:?} -> {route:?}");
    }
}
