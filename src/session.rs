use std::{path::Path, sync::Arc};

use shakmaty::{
    Bitboard, Board, CastlingMode, Color as PieceColor, Piece, Position, Role, Setup, Square,
};

use crate::{
    audio::SoundEvent,
    chess::{
        Game, Outcome,
        clock::{self, Clock},
        input::{sound_for_move, uci_squares},
        review::{PositionEval, Review},
    },
    engine::{EngineInfo, EngineOutput, Score, UciClient},
    settings::Settings,
};

const HINT_MOVETIME_MS: u64 = 1500;
const REVIEW_DEPTH: u8 = 14;

struct ReviewRun {
    game: Game,
    start_fen: String,
    evals: Vec<PositionEval>,
    latest: Option<Score>,
    /// False until `readyok`: earlier output belongs to the interrupted analysis.
    ready: bool,
}

#[derive(PartialEq, Clone, Copy)]
pub enum AppMode {
    Play,
    Analyze,
    Setup,
}

/// A game with its engine, clock and review: everything the interface shows
/// but nothing about how it is drawn.
pub struct GameSession {
    pub game: Game,
    pub mode: AppMode,
    pub player_color: PieceColor,
    pub engine: Option<UciClient>,
    on_engine_output: Arc<dyn Fn() + Send + Sync>,
    pub engine_lines: Vec<EngineInfo>,
    pub eval_score: Option<Score>,
    pub engine_running: bool,
    pub settings: Settings,
    pub last_analyzed_fen: String,
    pub waiting_for_bestmove: bool,
    pub setup_board: Board,
    pub setup_turn: PieceColor,
    pub setup_error: Option<String>,
    review_run: Option<ReviewRun>,
    review: Option<Review>,
    pub clock: Option<Clock>,
    clock_plies: usize,
    now: f64,
    /// Abandoned searches whose output must be ignored when it arrives.
    stale_searches: u32,
    pub waiting_for_hint: bool,
    pub hint: Option<(Square, Square, String)>,
    pub resigned: Option<PieceColor>,
    pub resign_armed: bool,
}

impl GameSession {
    /// `on_engine_output` runs on a background thread; it should cause a call to `update`.
    pub fn new(settings: Settings, on_engine_output: impl Fn() + Send + Sync + 'static) -> Self {
        let mut session = Self::without_engine(settings, Arc::new(on_engine_output));
        session.connect_engine();
        session
    }

    fn without_engine(settings: Settings, on_engine_output: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            game: Game::new(),
            mode: AppMode::Analyze,
            player_color: PieceColor::White,
            engine: None,
            on_engine_output,
            engine_lines: vec![],
            eval_score: None,
            engine_running: false,
            settings,
            last_analyzed_fen: String::new(),
            waiting_for_bestmove: false,
            setup_board: Board::empty(),
            setup_turn: PieceColor::White,
            setup_error: None,
            review_run: None,
            review: None,
            clock: None,
            clock_plies: 0,
            now: 0.0,
            stale_searches: 0,
            waiting_for_hint: false,
            hint: None,
            resigned: None,
            resign_armed: false,
        }
    }

    /// Handles engine output and the clock, and starts whatever search the
    /// position now calls for. `now` is in seconds on any steady time base.
    /// Returns the sounds of moves the engine played.
    pub fn update(&mut self, now: f64) -> Vec<SoundEvent> {
        self.now = now;
        let sounds = self.poll_engine();
        self.update_clock();

        if self.engine_turn_pending() {
            self.request_engine_move();
        }
        if self.review_run.is_some() && self.mode != AppMode::Analyze {
            self.cancel_review();
        }
        if self.analysis_is_outdated() {
            self.start_analysis();
        }
        sounds
    }

    /// True when the state changed since the last `update` in a way it must act
    /// on, so it has to run again without waiting for input or engine output.
    pub fn needs_update(&self) -> bool {
        // Without an engine `update` cannot start a search, so this would never settle.
        let search_due =
            self.engine.is_some() && (self.engine_turn_pending() || self.analysis_is_outdated());
        let clock_due = self.clock.is_some() && self.clock_plies != self.game.moves.len();
        search_due || clock_due
    }

    fn engine_turn_pending(&self) -> bool {
        self.mode == AppMode::Play
            && !self.waiting_for_bestmove
            && !self.play_is_over()
            && self.game.at_end()
            && self.game.current_position().turn() != self.player_color
    }

    fn analysis_is_outdated(&self) -> bool {
        self.mode == AppMode::Analyze
            && self.review_run.is_none()
            && self.game.current_fen() != self.last_analyzed_fen
    }

    /// The sound of the move leading to the position shown, if there is one.
    pub fn last_move_sound(&self) -> Option<SoundEvent> {
        let m = self.game.moves.get(self.game.cursor.checked_sub(1)?)?;
        Some(self.final_sound(sound_for_move(m, self.game.current_position())))
    }

    /// Replaces a move's sound with the end-of-game one if it ended the game.
    pub fn final_sound(&self, event: SoundEvent) -> SoundEvent {
        game_end_sound(
            event,
            self.game.outcome(),
            (self.mode == AppMode::Play).then_some(self.player_color),
        )
    }

    fn connect_engine(&mut self) {
        let notify = Arc::clone(&self.on_engine_output);
        let path = Path::new(&self.settings.engine_path);
        self.engine = UciClient::new(path, move || notify()).ok();
    }

    pub fn reconnect_engine(&mut self) {
        self.connect_engine();
        self.engine_lines.clear();
        self.eval_score = None;
        self.engine_running = false;
        self.stale_searches = 0;
        self.waiting_for_bestmove = false;
        self.waiting_for_hint = false;
        if let Some(engine) = &self.engine {
            if self.settings.limit_strength {
                engine.set_elo(self.settings.engine_elo);
            } else {
                engine.disable_limit_strength();
            }
        }
    }

    pub fn start_analysis(&mut self) {
        self.review_run = None;
        let Some(engine) = &self.engine else { return };
        let fen = self.game.current_fen();
        if fen == self.last_analyzed_fen && self.engine_running {
            return;
        }
        let uci_moves = self.game.uci_moves_to_cursor();
        if self.engine_running {
            engine.stop();
            self.stale_searches += 1;
        }
        engine.set_position(&self.game.start_fen(), &uci_moves);
        engine.go_depth(self.settings.analysis_depth, self.settings.multipv);
        self.engine_running = true;
        self.last_analyzed_fen = fen;
        self.engine_lines.clear();
    }

    fn request_engine_move(&mut self) {
        let Some(engine) = &self.engine else { return };
        let uci_moves = self.game.uci_moves_to_cursor();
        if self.engine_running {
            engine.stop();
            self.stale_searches += 1;
        }
        engine.set_position(&self.game.start_fen(), &uci_moves);
        if self.settings.limit_strength {
            engine.set_elo(self.settings.engine_elo);
        } else {
            engine.disable_limit_strength();
        }
        match &self.clock {
            Some(clock) => engine.go_clock(
                clock.remaining_ms(PieceColor::White).max(1) as u64,
                clock.remaining_ms(PieceColor::Black).max(1) as u64,
                clock.increment_ms() as u64,
                clock.increment_ms() as u64,
                self.settings.movetime_ms,
            ),
            None => engine.go_movetime(self.settings.movetime_ms),
        }
        self.engine_running = true;
        self.waiting_for_bestmove = true;
        self.waiting_for_hint = false;
        self.engine_lines.clear();
    }

    pub fn start_review(&mut self) {
        let Some(engine) = &self.engine else { return };
        if self.game.moves.is_empty() {
            return;
        }
        engine.stop();
        engine.is_ready();
        self.review = None;
        self.review_run = Some(ReviewRun {
            start_fen: self.game.start_fen(),
            game: self.game.clone(),
            evals: vec![],
            latest: None,
            ready: false,
        });
        self.engine_running = true;
        self.engine_lines.clear();
    }

    pub fn cancel_review(&mut self) {
        if self.review_run.take().is_some() {
            if let Some(engine) = &self.engine {
                engine.stop();
            }
            self.engine_running = false;
            self.last_analyzed_fen.clear();
        }
    }

    fn review_advance(&mut self) {
        let Some(run) = &mut self.review_run else {
            return;
        };

        while let Some(pos) = run.game.positions.get(run.evals.len()) {
            match PositionEval::terminal(pos) {
                Some(eval) => run.evals.push(eval),
                None => break,
            }
        }

        let ply = run.evals.len();
        if ply < run.game.positions.len() {
            if let Some(engine) = &self.engine {
                run.latest = None;
                engine.set_position(&run.start_fen, &run.game.uci_moves(ply));
                engine.go_depth(REVIEW_DEPTH, 1);
            }
            return;
        }

        let run = self.review_run.take().expect("checked above");
        self.review = Review::build(&run.game, run.evals);
        self.engine_running = false;
        self.last_analyzed_fen.clear();
    }

    fn review_handle(&mut self, msg: EngineOutput) {
        let Some(run) = &mut self.review_run else {
            return;
        };
        match msg {
            EngineOutput::Ready => {
                run.ready = true;
                self.review_advance();
            }
            _ if !run.ready => {}
            EngineOutput::Info(info) => {
                if info.multipv == 1 && !info.pv.is_empty() {
                    run.latest = Some(info.score);
                }
            }
            EngineOutput::BestMove(best) => {
                let ply = run.evals.len();
                if let Some(pos) = run.game.positions.get(ply) {
                    let score = run.latest.take().unwrap_or(Score::Cp(0));
                    run.evals
                        .push(PositionEval::from_engine(&score, pos.turn(), best));
                }
                self.review_advance();
            }
        }
    }

    pub fn review_progress(&self) -> Option<f32> {
        self.review_run
            .as_ref()
            .map(|run| run.evals.len() as f32 / run.game.positions.len() as f32)
    }

    pub fn current_review(&self) -> Option<&Review> {
        self.review.as_ref().filter(|r| r.matches(&self.game))
    }

    pub fn stop_search(&mut self) {
        if self.engine_running
            && let Some(engine) = &self.engine
        {
            engine.stop();
            self.stale_searches += 1;
        }
        self.engine_running = false;
        self.waiting_for_bestmove = false;
        self.waiting_for_hint = false;
    }

    pub fn play_is_over(&self) -> bool {
        self.resigned.is_some() || self.flagged().is_some() || self.game.outcome().is_some()
    }

    pub fn players_turn(&self) -> bool {
        self.mode == AppMode::Play
            && !self.play_is_over()
            && self.game.at_end()
            && self.game.current_position().turn() == self.player_color
    }

    pub fn request_hint(&mut self) {
        if !self.players_turn() || self.engine.is_none() {
            return;
        }
        self.stop_search();
        let Some(engine) = &self.engine else { return };
        engine.set_position(&self.game.start_fen(), &self.game.uci_moves_to_cursor());
        engine.disable_limit_strength();
        engine.go_movetime(self.settings.movetime_ms.min(HINT_MOVETIME_MS));
        self.engine_running = true;
        self.waiting_for_hint = true;
        self.hint = None;
    }

    pub fn takeback(&mut self) {
        let player_to_move = self.game.positions[self.game.moves.len()].turn() == self.player_color;
        let plies = takeback_plies(self.game.moves.len(), player_to_move);
        if plies == 0 {
            return;
        }
        self.stop_search();
        self.game.take_back(plies);
        self.game
            .headers
            .insert("Result".to_string(), "*".to_string());
        self.resigned = None;
        self.resign_armed = false;
        self.hint = None;
    }

    pub fn resign(&mut self) {
        if self.mode != AppMode::Play || self.play_is_over() {
            return;
        }
        self.stop_search();
        self.resigned = Some(self.player_color);
        self.resign_armed = false;
        self.hint = None;
        let result = match self.player_color {
            PieceColor::White => "0-1",
            PieceColor::Black => "1-0",
        };
        self.game
            .headers
            .insert("Result".to_string(), result.to_string());
    }

    pub fn play_from_here(&mut self) {
        self.stop_search();
        self.game.truncate_to_cursor();
        self.game
            .headers
            .insert("Result".to_string(), "*".to_string());
        self.player_color = self.game.current_position().turn();
        self.mode = AppMode::Play;
        self.resigned = None;
        self.resign_armed = false;
        self.hint = None;
        self.engine_lines.clear();
    }

    fn poll_engine(&mut self) -> Vec<SoundEvent> {
        let mut sounds = vec![];
        let Some(engine) = &self.engine else {
            return sounds;
        };
        // Drain all pending output first so the engine borrow ends before we
        // mutate `self` while handling each message.
        let messages: Vec<EngineOutput> = std::iter::from_fn(|| engine.try_recv()).collect();

        // The search for the position now shown has not started yet.
        let outdated = self.analysis_is_outdated();

        for msg in messages {
            if self.review_run.is_some() {
                self.review_handle(msg);
                continue;
            }
            match msg {
                EngineOutput::Info(_) if self.stale_searches > 0 || outdated => {}
                EngineOutput::BestMove(_) if self.stale_searches > 0 => {
                    self.stale_searches -= 1;
                }
                EngineOutput::Info(info) => self.upsert_engine_line(info),
                EngineOutput::BestMove(mv_str) => {
                    self.engine_running = false;
                    if self.waiting_for_hint {
                        self.waiting_for_hint = false;
                        self.hint = uci_squares(&mv_str)
                            .map(|(from, to)| (from, to, self.game.current_fen()));
                    } else if self.waiting_for_bestmove && self.mode == AppMode::Play {
                        self.waiting_for_bestmove = false;
                        if self.game.make_uci_move(&mv_str).is_ok() {
                            sounds.extend(self.last_move_sound());
                        }
                    }
                }
                EngineOutput::Ready => {}
            }
        }
        sounds
    }

    /// Store an engine line at its MultiPV slot, growing `engine_lines` with
    /// placeholders if a higher-numbered line arrives before the lower ones.
    fn upsert_engine_line(&mut self, mut info: EngineInfo) {
        if self.game.current_position().turn() != PieceColor::White {
            info.score = info.score.negated();
        }

        if info.multipv == 1 {
            self.eval_score = Some(info.score.clone());
        }

        let idx = info.multipv.saturating_sub(1) as usize;
        while self.engine_lines.len() <= idx {
            let slot = self.engine_lines.len() as u8 + 1;
            self.engine_lines.push(EngineInfo::placeholder(slot));
        }
        self.engine_lines[idx] = info;
    }

    pub fn reset_clock(&mut self) {
        self.clock = (self.mode == AppMode::Play)
            .then(|| clock::preset(&self.settings.time_control))
            .flatten()
            .map(Clock::new);
        self.clock_plies = self.game.moves.len();
    }

    fn update_clock(&mut self) {
        let now = self.now;
        let active = self.mode == AppMode::Play && !self.play_is_over();
        let Some(clock) = &mut self.clock else { return };

        let plies = self.game.moves.len();
        for before in self
            .game
            .positions
            .iter()
            .take(plies)
            .skip(self.clock_plies)
        {
            clock.on_move(before.turn(), now);
        }
        self.clock_plies = plies;

        if active {
            clock.tick(now);
        } else {
            clock.pause(now);
        }

        if let Some(loser) = clock.flagged()
            && self.game.headers.get("Result").map(String::as_str) == Some("*")
        {
            let result = match loser {
                PieceColor::White => "0-1",
                PieceColor::Black => "1-0",
            };
            self.game
                .headers
                .insert("Result".to_string(), result.to_string());
            if let Some(engine) = &self.engine {
                engine.stop();
            }
            self.waiting_for_bestmove = false;
        }
    }

    pub fn flagged(&self) -> Option<PieceColor> {
        self.clock.as_ref().and_then(Clock::flagged)
    }

    pub fn new_game(&mut self) {
        self.game = Game::new();
        self.reset_clock();
        self.engine_lines.clear();
        self.eval_score = None;
        self.stop_search();
        self.last_analyzed_fen = String::new();
        self.resigned = None;
        self.resign_armed = false;
        self.hint = None;

        if self.mode == AppMode::Analyze {
            self.start_analysis();
        } else {
            // In play mode, if player is black, engine makes first move
            if self.player_color == PieceColor::Black {
                self.request_engine_move();
            }
        }
    }

    /// Replace the current game and reset analysis state, optionally switching
    /// to analyze mode.
    pub fn load_game(&mut self, game: Game, switch_to_analyze: bool) {
        self.game = game;
        self.clock = None;
        self.clock_plies = self.game.moves.len();
        self.engine_lines.clear();
        self.eval_score = None;
        self.resigned = None;
        self.resign_armed = false;
        self.hint = None;
        if switch_to_analyze {
            self.mode = AppMode::Analyze;
        }
        self.start_analysis();
    }

    pub fn enter_setup(&mut self) {
        let pos = self.game.current_position();
        self.setup_board = pos.board().clone();
        self.setup_turn = pos.turn();
        self.setup_error = None;
        self.engine_lines.clear();
        self.mode = AppMode::Setup;
    }

    pub fn analyze_setup_position(&mut self) {
        let mut setup = Setup::empty();
        setup.board = self.setup_board.clone();
        setup.turn = self.setup_turn;
        setup.castling_rights = infer_castling(&self.setup_board);

        match setup.position::<shakmaty::Chess>(CastlingMode::Standard) {
            Ok(pos) => {
                self.setup_error = None;
                self.load_game(Game::from_position(pos), true);
            }

            Err(e) => {
                self.setup_error = Some(format!("Invalid position: {e}"));
            }
        }
    }
}

/// The player's last move plus the engine's reply if it has answered; 0 before the player has moved.
pub fn takeback_plies(moves: usize, player_to_move: bool) -> usize {
    let wanted = if player_to_move { 2 } else { 1 };
    if moves >= wanted { wanted } else { 0 }
}

/// `player` is the human's colour when playing the engine.
fn game_end_sound(
    event: SoundEvent,
    outcome: Option<Outcome>,
    player: Option<PieceColor>,
) -> SoundEvent {
    match outcome {
        Some(Outcome::Checkmate { winner }) => match player {
            Some(color) if color != winner => SoundEvent::Defeat,
            _ => SoundEvent::Victory,
        },
        Some(o) if o.is_draw() => SoundEvent::Draw,
        _ => event,
    }
}

fn infer_castling(board: &Board) -> Bitboard {
    let mut rights = Bitboard::EMPTY;
    let has = |sq: Square, color: PieceColor, role: Role| {
        board.piece_at(sq) == Some(Piece { color, role })
    };

    if has(Square::E1, PieceColor::White, Role::King) {
        for corner in [Square::A1, Square::H1] {
            if has(corner, PieceColor::White, Role::Rook) {
                rights |= Bitboard::from_square(corner);
            }
        }
    }

    if has(Square::E8, PieceColor::Black, Role::King) {
        for corner in [Square::A8, Square::H8] {
            if has(corner, PieceColor::Black, Role::Rook) {
                rights |= Bitboard::from_square(corner);
            }
        }
    }

    rights
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, Sender};

    use super::*;
    use crate::{chess::input::try_make_move, engine::types::EngineCmd};

    fn session() -> GameSession {
        GameSession::without_engine(Settings::default(), Arc::new(|| {}))
    }

    fn session_with_engine() -> (GameSession, Receiver<EngineCmd>, Sender<EngineOutput>) {
        let (engine, commands, output) = UciClient::fake();
        let mut s = session();
        s.engine = Some(engine);
        (s, commands, output)
    }

    fn play(s: &mut GameSession, from: Square, to: Square) {
        try_make_move(&mut s.game, from, to).expect("legal move");
    }

    fn last_position(commands: &Receiver<EngineCmd>) -> (String, Vec<String>) {
        commands
            .try_iter()
            .filter_map(|c| match c {
                EngineCmd::SetPosition { fen, moves } => Some((fen, moves)),
                _ => None,
            })
            .last()
            .expect("a position was sent")
    }

    #[test]
    fn analysis_needs_one_update_after_the_position_changes() {
        let (mut s, _commands, _output) = session_with_engine();
        assert!(s.needs_update());
        s.update(0.0);
        assert!(!s.needs_update());

        play(&mut s, Square::E2, Square::E4);
        assert!(s.needs_update());
        s.update(0.1);
        assert!(!s.needs_update());

        s.game.go_back();
        assert!(s.needs_update());
    }

    #[test]
    fn the_engines_turn_needs_an_update_until_it_is_thinking() {
        let (mut s, _commands, output) = session_with_engine();
        s.mode = AppMode::Play;
        s.update(0.0);
        assert!(!s.needs_update());

        play(&mut s, Square::E2, Square::E4);
        assert!(s.needs_update());
        s.update(0.1);
        assert!(s.waiting_for_bestmove);
        assert!(!s.needs_update());

        output.send(EngineOutput::BestMove("e7e5".into())).unwrap();
        assert_eq!(s.update(0.2), vec![SoundEvent::Move]);
        assert_eq!(s.game.moves.len(), 2);
        assert!(!s.needs_update());
    }

    #[test]
    fn without_an_engine_no_update_is_ever_needed() {
        let mut s = session();
        assert!(!s.needs_update());
        play(&mut s, Square::E2, Square::E4);
        s.update(0.0);
        assert!(!s.needs_update());
        s.mode = AppMode::Play;
        assert!(!s.needs_update());
    }

    #[test]
    fn a_move_needs_an_update_to_start_the_clock_even_without_an_engine() {
        let mut s = session();
        s.mode = AppMode::Play;
        s.settings.time_control = "5+0".to_string();
        s.reset_clock();
        assert!(s.clock.is_some());
        play(&mut s, Square::E2, Square::E4);
        assert!(s.needs_update());
        s.update(1.0);
        assert!(!s.needs_update());
    }

    #[test]
    fn engine_lines_for_a_position_no_longer_shown_are_ignored() {
        let (mut s, _commands, output) = session_with_engine();
        s.update(0.0);
        let mut info = EngineInfo::placeholder(1);
        info.score = Score::Cp(30);
        output.send(EngineOutput::Info(info)).unwrap();

        play(&mut s, Square::E2, Square::E4);
        s.update(0.1);
        assert!(s.eval_score.is_none());
        assert!(s.engine_lines.is_empty());
    }

    #[test]
    fn a_hint_sends_the_start_position_with_the_moves_played() {
        let (mut s, commands, output) = session_with_engine();
        s.mode = AppMode::Play;
        play(&mut s, Square::E2, Square::E4);
        s.update(0.0);
        output.send(EngineOutput::BestMove("e7e5".into())).unwrap();
        s.update(0.1);
        let _ = commands.try_iter().count();

        s.request_hint();
        let (fen, moves) = last_position(&commands);
        assert_eq!(fen, s.game.start_fen());
        assert_eq!(moves, ["e2e4", "e7e5"]);
    }

    fn build_setup(board: Board, turn: PieceColor) -> Result<shakmaty::Chess, String> {
        let mut setup = Setup::empty();
        setup.castling_rights = infer_castling(&board);
        setup.board = board;
        setup.turn = turn;
        setup
            .position::<shakmaty::Chess>(CastlingMode::Standard)
            .map_err(|e| e.to_string())
    }

    fn place(board: &mut Board, sq: Square, color: PieceColor, role: Role) {
        board.set_piece_at(sq, Piece { color, role });
    }

    #[test]
    fn takeback_removes_own_move_and_engine_reply() {
        assert_eq!(takeback_plies(2, true), 2);
        assert_eq!(takeback_plies(7, true), 2);
        assert_eq!(takeback_plies(1, false), 1);
        assert_eq!(takeback_plies(6, false), 1);
    }

    #[test]
    fn takeback_is_unavailable_before_the_player_has_moved() {
        assert_eq!(takeback_plies(0, true), 0);
        assert_eq!(takeback_plies(1, true), 0);
        assert_eq!(takeback_plies(0, false), 0);
    }

    #[test]
    fn game_end_sound_depends_on_who_won() {
        let white_mates = Some(Outcome::Checkmate {
            winner: PieceColor::White,
        });
        let e = SoundEvent::Checkmate;
        assert_eq!(
            game_end_sound(e, white_mates, Some(PieceColor::White)),
            SoundEvent::Victory
        );
        assert_eq!(
            game_end_sound(e, white_mates, Some(PieceColor::Black)),
            SoundEvent::Defeat
        );
        assert_eq!(game_end_sound(e, white_mates, None), SoundEvent::Victory);
    }

    #[test]
    fn game_end_sound_for_draws_and_ordinary_moves() {
        assert_eq!(
            game_end_sound(
                SoundEvent::Capture,
                Some(Outcome::ThreefoldRepetition),
                Some(PieceColor::White)
            ),
            SoundEvent::Draw
        );
        assert_eq!(
            game_end_sound(SoundEvent::Move, Some(Outcome::FiftyMoveRule), None),
            SoundEvent::Draw
        );
        assert_eq!(
            game_end_sound(SoundEvent::Capture, None, None),
            SoundEvent::Capture
        );
    }

    #[test]
    fn infer_castling_only_when_king_and_rooks_home() {
        // Standard starting board grants all four rights.
        assert_eq!(infer_castling(&Board::new()), Bitboard::CORNERS);

        // King home but only one rook present -> only that corner.
        let mut board = Board::empty();
        place(&mut board, Square::E1, PieceColor::White, Role::King);
        place(&mut board, Square::H1, PieceColor::White, Role::Rook);
        assert_eq!(infer_castling(&board), Bitboard::from_square(Square::H1));

        // King off its home square -> no rights even with rooks in corners.
        let mut board = Board::empty();
        place(&mut board, Square::G1, PieceColor::White, Role::King);
        place(&mut board, Square::A1, PieceColor::White, Role::Rook);
        place(&mut board, Square::H1, PieceColor::White, Role::Rook);
        assert_eq!(infer_castling(&board), Bitboard::EMPTY);
    }

    #[test]
    fn build_setup_accepts_legal_position() {
        let mut board = Board::empty();
        place(&mut board, Square::E1, PieceColor::White, Role::King);
        place(&mut board, Square::E8, PieceColor::Black, Role::King);
        place(&mut board, Square::D1, PieceColor::White, Role::Queen);
        assert!(build_setup(board, PieceColor::White).is_ok());
    }

    #[test]
    fn build_setup_rejects_missing_king() {
        let mut board = Board::empty();
        place(&mut board, Square::E8, PieceColor::Black, Role::King);
        assert!(build_setup(board, PieceColor::White).is_err());
    }

    #[test]
    fn build_setup_rejects_pawn_on_back_rank() {
        let mut board = Board::empty();
        place(&mut board, Square::E1, PieceColor::White, Role::King);
        place(&mut board, Square::E8, PieceColor::Black, Role::King);
        place(&mut board, Square::A8, PieceColor::White, Role::Pawn);
        assert!(build_setup(board, PieceColor::White).is_err());
    }
}
