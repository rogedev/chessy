use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, Sender},
    thread,
};

use super::types::{EngineCmd, EngineInfo, EngineOutput, Score};

pub struct UciClient {
    tx: Sender<EngineCmd>,
    rx: Receiver<EngineOutput>,
    _child: Option<Child>,
}

impl UciClient {
    /// `on_output` is called from a background thread whenever `try_recv` has something new.
    pub fn new(path: &Path, on_output: impl Fn() + Send + 'static) -> anyhow::Result<Self> {
        let mut child = Command::new(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;

        let mut stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");

        let (tx_cmd, rx_cmd) = mpsc::channel::<EngineCmd>();
        let (tx_out, rx_out) = mpsc::channel::<EngineOutput>();

        // Writer thread: convert EngineCmd -> UCI text lines
        thread::spawn(move || {
            for cmd in rx_cmd {
                let line = match cmd {
                    EngineCmd::SetPosition { fen, moves } => position_command(&fen, &moves),
                    EngineCmd::Go { depth, multipv } => {
                        format!(
                            "setoption name MultiPV value {}\ngo depth {}",
                            multipv, depth
                        )
                    }
                    EngineCmd::GoMovetime { ms, multipv } => {
                        format!(
                            "setoption name MultiPV value {}\ngo movetime {}",
                            multipv, ms
                        )
                    }
                    EngineCmd::GoClock {
                        wtime_ms,
                        btime_ms,
                        winc_ms,
                        binc_ms,
                        max_ms,
                    } => go_clock_command(wtime_ms, btime_ms, winc_ms, binc_ms, max_ms),
                    EngineCmd::Stop => "stop".to_string(),
                    EngineCmd::IsReady => "isready".to_string(),
                    EngineCmd::SetOption { name, value } => {
                        format!("setoption name {} value {}", name, value)
                    }
                };
                for l in line.lines() {
                    if writeln!(stdin, "{}", l).is_err() {
                        return;
                    }
                }
                let _ = stdin.flush();
            }
        });

        // Reader thread: parse UCI output lines
        thread::spawn(move || read_output(BufReader::new(stdout), &tx_out, on_output));

        // Send UCI init
        tx_cmd.send(EngineCmd::SetOption {
            name: "UCI_AnalyseMode".to_string(),
            value: "true".to_string(),
        })?;

        Ok(Self {
            tx: tx_cmd,
            rx: rx_out,
            _child: Some(child),
        })
    }

    /// A client without a process: the test reads its commands and writes its output.
    #[cfg(test)]
    pub fn fake() -> (Self, Receiver<EngineCmd>, Sender<EngineOutput>) {
        let (tx, commands) = mpsc::channel();
        let (output, rx) = mpsc::channel();
        let client = Self {
            tx,
            rx,
            _child: None,
        };
        (client, commands, output)
    }

    pub fn send(&self, cmd: EngineCmd) {
        let _ = self.tx.send(cmd);
    }

    pub fn try_recv(&self) -> Option<EngineOutput> {
        self.rx.try_recv().ok()
    }

    pub fn set_position(&self, start_fen: &str, moves: &[String]) {
        self.send(EngineCmd::SetPosition {
            fen: start_fen.to_string(),
            moves: moves.to_vec(),
        });
    }

    pub fn go_depth(&self, depth: u8, multipv: u8) {
        self.send(EngineCmd::Go { depth, multipv });
    }

    pub fn go_movetime(&self, ms: u64) {
        self.send(EngineCmd::GoMovetime { ms, multipv: 1 });
    }

    pub fn is_ready(&self) {
        self.send(EngineCmd::IsReady);
    }

    /// The engine budgets its own time from the clocks, capped at `max_ms` per move.
    pub fn go_clock(&self, wtime_ms: u64, btime_ms: u64, winc_ms: u64, binc_ms: u64, max_ms: u64) {
        self.send(EngineCmd::GoClock {
            wtime_ms,
            btime_ms,
            winc_ms,
            binc_ms,
            max_ms,
        });
    }

    pub fn stop(&self) {
        self.send(EngineCmd::Stop);
    }

    pub fn set_elo(&self, elo: u32) {
        self.send(EngineCmd::SetOption {
            name: "UCI_LimitStrength".to_string(),
            value: "true".to_string(),
        });
        self.send(EngineCmd::SetOption {
            name: "UCI_Elo".to_string(),
            value: elo.to_string(),
        });
    }

    pub fn disable_limit_strength(&self) {
        self.send(EngineCmd::SetOption {
            name: "UCI_LimitStrength".to_string(),
            value: "false".to_string(),
        });
    }
}

fn read_output(reader: impl BufRead, tx: &Sender<EngineOutput>, on_output: impl Fn()) {
    for line in reader.lines() {
        let Ok(line) = line else { break };
        let output = if line == "readyok" {
            EngineOutput::Ready
        } else if let Some(rest) = line.strip_prefix("bestmove ") {
            // Forward "(none)" too: the app counts one bestmove per search.
            EngineOutput::BestMove(rest.split_whitespace().next().unwrap_or("").to_string())
        } else if let Some(info) = parse_info(&line) {
            EngineOutput::Info(info)
        } else {
            continue;
        };
        if tx.send(output).is_err() {
            break;
        }
        on_output();
    }
}

fn go_clock_command(wtime: u64, btime: u64, winc: u64, binc: u64, max_ms: u64) -> String {
    format!(
        "setoption name MultiPV value 1\n\
         go wtime {wtime} btime {btime} winc {winc} binc {binc} movetime {max_ms}"
    )
}

/// `moves` must lead from `start_fen`, never repeat moves already in the FEN.
fn position_command(start_fen: &str, moves: &[String]) -> String {
    let pos_str = if start_fen == "startpos" {
        "startpos".to_string()
    } else {
        format!("fen {}", start_fen)
    };
    if moves.is_empty() {
        format!("position {}", pos_str)
    } else {
        format!("position {} moves {}", pos_str, moves.join(" "))
    }
}

fn parse_info(line: &str) -> Option<EngineInfo> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    if tokens.first() != Some(&"info") {
        return None;
    }

    let mut depth = 0u8;
    let mut score: Option<Score> = None;
    let mut pv: Vec<String> = vec![];
    let mut multipv = 1u8;

    let mut i = 1;
    while i < tokens.len() {
        match tokens[i] {
            "depth" => {
                depth = tokens.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(0);
                i += 2;
            }
            "multipv" => {
                multipv = tokens.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(1);
                i += 2;
            }
            "score" => {
                match tokens.get(i + 1) {
                    Some(&"cp") => {
                        score = tokens
                            .get(i + 2)
                            .and_then(|s| s.parse().ok())
                            .map(Score::Cp);
                        i += 3;
                    }
                    Some(&"mate") => {
                        score = tokens
                            .get(i + 2)
                            .and_then(|s| s.parse().ok())
                            .map(Score::Mate);
                        i += 3;
                    }
                    _ => {
                        i += 1;
                    }
                }
                // skip "lowerbound" / "upperbound" if present
                if let Some(&"lowerbound") | Some(&"upperbound") = tokens.get(i) {
                    i += 1;
                }
            }
            "pv" => {
                i += 1;
                while i < tokens.len() {
                    pv.push(tokens[i].to_string());
                    i += 1;
                }
            }
            _ => {
                i += 1;
            }
        }
    }

    // Progress lines (currmove, nodes) have no pv and would blank the first line.
    if pv.is_empty() {
        return None;
    }

    Some(EngineInfo {
        depth,
        score: score.unwrap_or(Score::Cp(0)),
        pv,
        multipv,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_output_notifies_once_per_forwarded_line() {
        let (tx, rx) = mpsc::channel();
        let calls = std::cell::Cell::new(0);
        let text = "Stockfish 17\ninfo string hello\nreadyok\n\
                    info depth 5 multipv 1 score cp 20 pv e2e4\nbestmove e2e4 ponder e7e5\n";
        read_output(text.as_bytes(), &tx, || calls.set(calls.get() + 1));
        drop(tx);

        let got: Vec<EngineOutput> = rx.iter().collect();
        assert_eq!(calls.get(), got.len());
        assert!(matches!(got[0], EngineOutput::Ready));
        assert!(matches!(&got[1], EngineOutput::Info(i) if i.depth == 5));
        assert!(matches!(&got[2], EngineOutput::BestMove(m) if m == "e2e4"));
        assert_eq!(got.len(), 3);
    }

    #[test]
    fn parses_full_info_line() {
        let line = "info depth 20 seldepth 28 multipv 1 score cp 31 nodes 1000 nps 50000 \
                    time 20 pv e2e4 e7e5 g1f3";
        let info = parse_info(line).expect("should parse");
        assert_eq!(info.depth, 20);
        assert_eq!(info.multipv, 1);
        assert!(matches!(info.score, Score::Cp(31)));
        assert_eq!(info.pv, vec!["e2e4", "e7e5", "g1f3"]);
    }

    #[test]
    fn parses_mate_score() {
        let info = parse_info("info depth 10 score mate 3 pv e2e4").expect("should parse");
        assert!(matches!(info.score, Score::Mate(3)));
    }

    #[test]
    fn skips_bound_token_without_corrupting_pv() {
        let info =
            parse_info("info depth 12 score cp 45 upperbound pv e2e4 e7e5").expect("should parse");
        assert!(matches!(info.score, Score::Cp(45)));
        assert_eq!(info.pv, vec!["e2e4", "e7e5"]);
    }

    #[test]
    fn returns_none_for_non_info_line() {
        assert!(parse_info("bestmove e2e4 ponder e7e5").is_none());
        assert!(parse_info("readyok").is_none());
    }

    #[test]
    fn missing_score_defaults_to_zero_cp() {
        let info = parse_info("info depth 5 pv e2e4").expect("should parse");
        assert!(matches!(info.score, Score::Cp(0)));
    }

    #[test]
    fn go_clock_command_lists_both_clocks_and_the_cap() {
        let cmd = go_clock_command(300_000, 295_500, 2_000, 2_000, 2_000);
        let mut lines = cmd.lines();
        assert_eq!(lines.next(), Some("setoption name MultiPV value 1"));
        assert_eq!(
            lines.next(),
            Some("go wtime 300000 btime 295500 winc 2000 binc 2000 movetime 2000")
        );
        assert_eq!(lines.next(), None);
    }

    #[test]
    fn ignores_progress_lines_without_a_pv() {
        assert!(parse_info("info depth 20 currmove e2e4 currmovenumber 1").is_none());
        assert!(parse_info("info nodes 120000 nps 1200000 hashfull 12 time 100").is_none());
        assert!(parse_info("info string NNUE evaluation enabled").is_none());
    }

    #[test]
    fn position_command_formats_fen_and_moves() {
        let fen = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";
        assert_eq!(position_command(fen, &[]), format!("position fen {fen}"));
        assert_eq!(
            position_command(fen, &["g1f3".to_string(), "g8f6".to_string()]),
            format!("position fen {fen} moves g1f3 g8f6")
        );
        assert_eq!(
            position_command("startpos", &["e2e4".to_string()]),
            "position startpos moves e2e4"
        );
    }
}
