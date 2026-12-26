// Temporary: shows std leaking one command's pipes into another started at the same moment on macOS.
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static ONE: Mutex<()> = Mutex::new(());

fn main() {
    for locked in [false, true] {
        let stop = AtomicBool::new(false);
        let (mut asked, mut held, mut worst) = (0u32, 0u32, Duration::ZERO);
        std::thread::scope(|s| {
            s.spawn(|| {
                let mut children = vec![];
                while !stop.load(Ordering::Relaxed) {
                    let guard = locked.then(|| ONE.lock().unwrap());
                    children.push(
                        Command::new("sleep")
                            .arg("2")
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .spawn()
                            .unwrap(),
                    );
                    drop(guard);
                    std::thread::sleep(Duration::from_millis(20));
                }
                for mut c in children {
                    let _ = c.wait();
                }
            });
            let started = Instant::now();
            while started.elapsed() < Duration::from_secs(60) {
                let t = Instant::now();
                let guard = locked.then(|| ONE.lock().unwrap());
                let child = Command::new("true")
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                drop(guard);
                child.wait_with_output().unwrap();
                asked += 1;
                worst = worst.max(t.elapsed());
                if t.elapsed() > Duration::from_secs(1) {
                    held += 1;
                }
            }
            stop.store(true, Ordering::Relaxed);
        });
        println!("locked={locked}: {held} of {asked} outputs waited for the other command, worst {worst:?}");
    }
}
