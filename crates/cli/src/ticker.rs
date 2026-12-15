//! One-line progress for long jobs (video). On a terminal the line is redrawn in
//! place; in a log, each step gets its own line plus a mark every quarter.

use std::io::{IsTerminal, Write};
use std::time::{Duration, Instant};

use densify_video::Progress;

pub struct Ticker {
    name: String,
    tty: bool,
    stage: String,
    fraction: Option<f64>,
    drawn: Instant,
    width: usize,
    quarter: u32,
}

impl Ticker {
    pub fn new(name: String) -> Self {
        Self {
            name,
            tty: std::io::stderr().is_terminal(),
            stage: String::new(),
            fraction: None,
            drawn: Instant::now() - Duration::from_secs(1),
            width: 0,
            quarter: 0,
        }
    }

    pub fn update(&mut self, p: Progress) {
        match p {
            Progress::Stage(stage) => {
                self.stage = stage;
                self.fraction = None;
                self.quarter = 0;
                if self.tty {
                    self.draw();
                } else {
                    eprintln!("  {}: {}", self.name, self.stage);
                }
            }
            // The stage that follows says so.
            Progress::Resumed { .. } => {}
            Progress::Fraction(f) => {
                self.fraction = Some(f);
                if self.tty {
                    if self.drawn.elapsed() >= Duration::from_millis(250) {
                        self.draw();
                    }
                } else {
                    let quarter = (f * 4.0).floor() as u32;
                    if quarter > self.quarter && quarter < 4 {
                        self.quarter = quarter;
                        eprintln!("  {}: {} {}%", self.name, self.stage, quarter * 25);
                    }
                }
            }
        }
    }

    fn draw(&mut self) {
        let mut line = format!("  {}: {}", self.name, self.stage);
        if let Some(f) = self.fraction {
            line.push_str(&format!(" {:.0}%", f * 100.0));
        }
        let len = line.chars().count();
        // Pad over whatever the previous, longer line left behind.
        let pad = self.width.saturating_sub(len);
        eprint!("\r{line}{}", " ".repeat(pad));
        let _ = std::io::stderr().flush();
        self.width = len;
        self.drawn = Instant::now();
    }

    /// Clear the line so the final status prints cleanly.
    pub fn finish(&mut self) {
        if self.tty && self.width > 0 {
            eprint!("\r{}\r", " ".repeat(self.width));
            let _ = std::io::stderr().flush();
            self.width = 0;
        }
    }
}
