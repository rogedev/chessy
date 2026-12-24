//! Throwaway trial: Chessy's board and engine lines drawn with GPUI.
//! Run from the repository root so `assets/` is found:
//! `cargo run --release --manifest-path spikes/gpui-board/Cargo.toml [game.pgn]`
#![allow(dead_code)]

#[path = "../../../src/ui/animation.rs"]
mod animation;
#[path = "../../../src/audio.rs"]
mod audio;
#[path = "../../../src/chess/mod.rs"]
mod chess;
#[path = "../../../src/engine/mod.rs"]
mod engine;
#[path = "../../../src/paths.rs"]
mod paths;
#[path = "../../../src/session.rs"]
mod session;
#[path = "../../../src/settings.rs"]
mod settings;

mod board;
mod pieces;

use std::{
    path::Path,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui_kit::{
    AppContext as _, Bounds, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    KeyDownEvent, ParentElement as _, Render, Styled as _, Subscription, TaskExt as _, Window,
    WindowBounds, WindowOptions,
    component::{
        Theme, ThemeMode,
        slider::{Slider, SliderEvent, SliderState},
        switch::Switch,
    },
    div, px, rgb, size,
};
use shakmaty::{Color as PieceColor, Position as _, Square};

use animation::MoveAnimator;
use audio::{AudioPlayer, SoundEvent};
use chess::{input, notation::pv_to_san, pgn};
use pieces::Pieces;
use session::{AppMode, GameSession};
use settings::Settings;

const ENGINE_REDRAW_INTERVAL: Duration = Duration::from_millis(33);

struct ChessyView {
    session: GameSession,
    animator: MoveAnimator,
    audio: Option<AudioPlayer>,
    pieces: Rc<Pieces>,
    input: BoardInput,
    flipped: bool,
    depth: Entity<SliderState>,
    focus: FocusHandle,
    started: Instant,
    stats: Option<FrameStats>,
    _depth_changes: Subscription,
}

#[derive(Default)]
struct BoardInput {
    selected: Option<Square>,
    drag: Option<(Square, gpui_kit::Point<gpui_kit::Pixels>)>,
}

impl ChessyView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = Settings::load();
        let pieces = Rc::new(Pieces::load(&settings.piece_set));

        let depth = cx.new(|_| {
            SliderState::new()
                .min(10.0)
                .max(30.0)
                .step(1.0)
                .default_value(f32::from(settings.analysis_depth))
        });
        let depth_changes = cx.subscribe(&depth, |this: &mut Self, _, event, cx| {
            if let SliderEvent::Release(value) = event {
                this.session.settings.analysis_depth = value.end() as u8;
                this.session.last_analyzed_fen.clear();
                this.update_session(cx);
            }
        });

        // One slot is enough: a pending wake-up covers any later output.
        let (wake, woken) = async_channel::bounded(1);
        let mut session = GameSession::new(settings, move || {
            let _ = wake.try_send(());
        });
        if let Some(path) = std::env::args().nth(1)
            && let Ok(games) = pgn::load_pgn(Path::new(&path))
            && let Some(game) = games.into_iter().next()
        {
            session.load_game(game, true);
        }
        session.start_analysis();

        cx.spawn_in(window, async move |this, cx| {
            while woken.recv().await.is_ok() {
                if this.update(cx, |this, cx| this.update_session(cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(ENGINE_REDRAW_INTERVAL).await;
            }
        })
        .detach();

        let focus = cx.focus_handle();
        focus.focus(window, cx);
        Self {
            session,
            animator: MoveAnimator::default(),
            audio: AudioPlayer::new(),
            pieces,
            input: BoardInput::default(),
            flipped: false,
            depth,
            focus,
            started: Instant::now(),
            stats: std::env::var_os("GPUI_BOARD_STATS").map(|_| FrameStats::default()),
            _depth_changes: depth_changes,
        }
    }

    fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    /// Unlike egui there is no frame loop: whoever changes the session calls this.
    fn update_session(&mut self, cx: &mut Context<Self>) {
        let sounds = self.session.update(self.now());
        for sound in sounds {
            self.play(sound);
        }
        cx.notify();
    }

    fn play(&self, sound: SoundEvent) {
        if let Some(audio) = &self.audio {
            audio.play(sound);
        }
    }

    fn can_move(&self) -> bool {
        !self.session.game.is_game_over()
            && (self.session.mode == AppMode::Analyze || self.session.players_turn())
    }

    fn press(&mut self, sq: Square, at: gpui_kit::Point<gpui_kit::Pixels>, cx: &mut Context<Self>) {
        if !self.can_move() {
            return;
        }
        let pos = self.session.game.current_position();
        let own = pos.board().color_at(sq) == Some(pos.turn());
        match self.input.selected {
            Some(from) if from != sq && !own => self.try_move(from, sq, false),
            _ if own => {
                self.input.drag = Some((sq, at));
                // A second click on the same piece drops the selection on release.
                self.input.selected = (self.input.selected != Some(sq)).then_some(sq);
            }
            _ => self.input.selected = None,
        }
        self.update_session(cx);
    }

    fn release(&mut self, sq: Option<Square>, cx: &mut Context<Self>) {
        let Some((from, _)) = self.input.drag.take() else {
            return;
        };
        if let Some(to) = sq
            && to != from
        {
            self.try_move(from, to, true);
        }
        self.update_session(cx);
    }

    fn try_move(&mut self, from: Square, to: Square, dropped: bool) {
        let game = &mut self.session.game;
        // The trial always promotes to a queen.
        let sound = if input::is_promotion_move(game, from, to) {
            input::try_make_promotion_move(game, from, to, shakmaty::Role::Queen)
        } else {
            input::try_make_move(game, from, to)
        };
        self.input.selected = None;
        if let Some(sound) = sound {
            self.animator.skip_next = dropped;
            self.play(self.session.final_sound(sound));
        }
    }

    fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "left" => self.session.game.go_back(),
            "right" => self.session.game.go_forward(),
            "home" => self.session.game.go_to_start(),
            "end" => self.session.game.go_to_end(),
            "f" => self.flipped = !self.flipped,
            _ => return,
        };
        self.input = BoardInput::default();
        self.update_session(cx);
    }

    fn set_play_mode(&mut self, play: bool, cx: &mut Context<Self>) {
        self.session.stop_search();
        self.session.mode = if play {
            AppMode::Play
        } else {
            AppMode::Analyze
        };
        self.session.player_color = if self.flipped {
            PieceColor::Black
        } else {
            PieceColor::White
        };
        self.session.last_analyzed_fen.clear();
        self.session.engine_lines.clear();
        self.update_session(cx);
    }

    fn side_panel(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let position = self.session.game.current_position();
        let lines = self.session.engine_lines.iter().map(|line| {
            div()
                .flex()
                .gap_2()
                .text_sm()
                .child(div().w(px(52.)).child(line.score.display()))
                .child(
                    div()
                        .w(px(28.))
                        .text_color(rgb(0x96969c))
                        .child(format!("d{}", line.depth)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(pv_to_san(position, &line.pv)),
                )
        });
        let playing = self.session.mode == AppMode::Play;
        let status = match &self.session.engine {
            None => "Engine offline",
            Some(_) if self.session.waiting_for_bestmove => "Engine is thinking…",
            Some(_) => "",
        };

        div()
            .w(px(300.))
            .h_full()
            .p_3()
            .flex()
            .flex_col()
            .gap_3()
            .bg(rgb(0x252528))
            .child(
                Switch::new("play")
                    .label("Play vs engine")
                    .checked(playing)
                    .on_change(cx.listener(|this, on: &bool, _, cx| this.set_play_mode(*on, cx))),
            )
            .child(
                Switch::new("arrow")
                    .label("Best-move arrow")
                    .checked(self.session.settings.engine_arrow)
                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                        this.session.settings.engine_arrow = *on;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .text_sm()
                    .child(format!("Depth {}", self.session.settings.analysis_depth)),
            )
            .child(div().child(Slider::new(&self.depth)))
            .child(div().h(px(1.)).bg(rgb(0x3c3c41)))
            .children(lines)
            .child(div().text_sm().text_color(rgb(0x96969c)).child(status))
            .child(div().text_sm().child(self.session.game.san.join(" ")))
    }
}

impl Render for ChessyView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(stats) = &mut self.stats {
            stats.frame();
        }
        let now = self.now();
        self.animator.update(
            &self.session.game,
            now,
            self.session.settings.animate_moves && !cx.reduce_motion(),
        );
        if self.animator.is_active() {
            window.request_animation_frame();
        }

        div()
            .size_full()
            .flex()
            .bg(rgb(0x1c1c1e))
            .text_color(rgb(0xe2e2e4))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event, _, cx| this.key(event, cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .p_4()
                    .child(board::board(self, now, cx.entity())),
            )
            .child(self.side_panel(cx))
    }
}

/// Printed once a second: frames drawn and the longest gap between two frames
/// less than 100 ms apart (longer gaps mean there was nothing to draw).
#[derive(Default)]
struct FrameStats {
    since: Option<Instant>,
    last: Option<Instant>,
    frames: u32,
    worst: Duration,
}

impl FrameStats {
    fn frame(&mut self) {
        let now = Instant::now();
        if let Some(last) = self.last.replace(now) {
            let gap = now - last;
            if gap < Duration::from_millis(100) {
                self.worst = self.worst.max(gap);
            }
        }
        self.frames += 1;
        let since = *self.since.get_or_insert(now);
        if now - since >= Duration::from_secs(1) {
            eprintln!(
                "{} frames in {:.1} s, worst gap {:.1} ms",
                self.frames,
                (now - since).as_secs_f32(),
                self.worst.as_secs_f32() * 1000.0
            );
            (self.since, self.frames, self.worst) = (Some(now), 0, Duration::ZERO);
        }
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);
            cx.on_window_closed(|cx, _| cx.quit()).detach();

            let bounds = Bounds::centered(None, size(px(960.), px(720.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                window.set_window_title("Chessy (GPUI trial)");
                cx.new(|cx| ChessyView::new(window, cx))
            })
            .detach_and_log_err(cx);
        });
}
