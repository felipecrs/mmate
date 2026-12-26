// Temporary: shows a child keeping a pipe that another thread was still marking close-on-exec (macOS).
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

static ONE: Mutex<()> = Mutex::new(());

fn main() {
    for locked in [false, true] {
        let guard = || locked.then(|| ONE.lock().unwrap());
        let open = || {
            let one = guard();
            let child = Command::new("ls")
                .arg("/dev/fd")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            drop(one);
            child.wait_with_output().unwrap().stdout.split(|&b| b == b'\n').count()
        };
        let usual = open();
        let stop = AtomicBool::new(false);
        let mut kept = 0;
        std::thread::scope(|s| {
            s.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    let one = guard();
                    drop(std::io::pipe().unwrap());
                    drop(one);
                    std::thread::yield_now();
                }
            });
            for _ in 0..3000 {
                kept += usize::from(open() > usual);
            }
            stop.store(true, Ordering::Relaxed);
        });
        println!("locked={locked}: {kept} of 3000 children kept another thread's pipe");
    }
}
