use std::{path::Path, time::Duration};

use egui::{Color32, Context, FontId, Key, RichText, Ui};
use shakmaty::{Board, Color as PieceColor, Piece, Position, Role};

use crate::{
    audio::{AudioPlayer, SoundEvent},
    chess::{
        Game,
        clock::{self, Clock, format_clock},
        input::{try_make_promotion_move, uci_squares},
        material::{captured_pieces, material_balance},
        openings::OpeningBook,
        pgn,
        review::Review,
    },
    session::{AppMode, GameSession, takeback_plies},
    settings::Settings,
    ui::{
        analysis::{show_analysis_panel, show_eval_bar},
        board::{
            BOARD_THEMES, BoardInteraction, BoardStyle, BoardTheme, BoardWidget, PieceTextures,
            SetupBoardWidget, available_piece_sets,
        },
        captured::show_captured,
        graph::show_eval_graph,
        moves::show_moves_panel,
        picker::show_game_picker,
        theme::{self, Palette},
    },
};

const SHORTCUT_NEW_GAME: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::N);
const SHORTCUT_OPEN_PGN: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::O);
const SHORTCUT_SAVE_PGN: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, Key::S);
const SHORTCUT_COPY_PGN: egui::KeyboardShortcut = egui::KeyboardShortcut::new(
    egui::Modifiers::COMMAND.plus(egui::Modifiers::SHIFT),
    Key::C,
);

const ENGINE_REPAINT_INTERVAL: Duration = Duration::from_millis(33);

const BOARD_MARGIN: f32 = 14.0;
const EVAL_BAR_WIDTH: f32 = 30.0;
const EVAL_BAR_GAP: f32 = 10.0;

const SKILL_PRESETS: &[(&str, u32)] = &[
    ("Beginner", 800),
    ("Casual", 1200),
    ("Intermediate", 1600),
    ("Advanced", 2000),
    ("Strong", 2400),
];

pub struct ChessyApp {
    session: GameSession,
    show_settings: bool,
    flipped: bool,
    interaction: BoardInteraction,
    show_about: bool,
    piece_textures: PieceTextures,
    audio: Option<AudioPlayer>,
    setup_palette: Option<Piece>,
    applied_theme: Option<bool>,
    pgn_games: Vec<Game>,
    pgn_current: Option<usize>,
    pgn_filter: String,
    show_game_picker: bool,
}

impl ChessyApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let settings = Settings::load();
        let ctx = cc.egui_ctx.clone();
        let piece_textures = PieceTextures::load(&settings.piece_set);

        let mut app = Self {
            session: GameSession::new(settings, move || {
                // The engine prints lines in bursts: draw them together.
                ctx.request_repaint_after(ENGINE_REPAINT_INTERVAL);
            }),
            show_settings: false,
            flipped: false,
            interaction: BoardInteraction::default(),
            show_about: false,
            piece_textures,
            audio: AudioPlayer::new(),
            setup_palette: None,
            applied_theme: None,
            pgn_games: vec![],
            pgn_current: None,
            pgn_filter: String::new(),
            show_game_picker: false,
        };

        if let Some(arg) = std::env::args().nth(1)
            && let Ok(games) = pgn::load_pgn(Path::new(&arg))
        {
            app.open_games(games);
        }

        app.session.start_analysis();
        app
    }

    fn board_style(&self) -> BoardStyle {
        BoardStyle {
            theme: BoardTheme::resolve(
                &self.session.settings.board_theme,
                self.session.settings.dark_theme,
            ),
            show_coordinates: self.session.settings.show_coordinates,
        }
    }

    fn open_pgn(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("PGN files", &["pgn"])
            .pick_file()
            && let Ok(games) = pgn::load_pgn(&path)
        {
            self.open_games(games);
        }
    }

    fn open_games(&mut self, games: Vec<Game>) {
        let Some(first) = games.first().cloned() else {
            return;
        };
        self.show_game_picker = games.len() > 1;
        self.pgn_filter.clear();
        self.pgn_games = games;
        self.pgn_current = Some(0);
        self.session.load_game(first, true);
    }

    fn pick_game(&mut self, idx: usize) {
        if let Some(game) = self.pgn_games.get(idx).cloned() {
            self.pgn_current = Some(idx);
            self.session.load_game(game, true);
        }
    }

    fn save_pgn(&self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("PGN files", &["pgn"])
            .save_file()
        {
            let _ = pgn::save_pgn(std::slice::from_ref(&self.session.game), &path);
        }
    }

    fn paste_fen(&mut self) {
        let Ok(mut clipboard) = arboard::Clipboard::new() else {
            return;
        };
        let Ok(text) = clipboard.get_text() else {
            return;
        };
        let text = text.trim();

        // Accept either a raw FEN or a full PGN; the PGN path also switches to
        // analyze mode.
        if let Ok(game) = Game::from_fen(text) {
            self.session.load_game(game, false);
        } else {
            self.open_games(pgn::load_pgn_str(text));
        }
    }

    fn copy_pgn(&self) {
        if let Ok(mut clipboard) = arboard::Clipboard::new() {
            let _ = clipboard.set_text(self.session.game.to_pgn());
        }
    }

    fn copy_fen(&self) {
        if let Ok(mut clipboard) = arboard::Clipboard::new() {
            let _ = clipboard.set_text(self.session.game.current_fen());
        }
    }

    fn handle_keyboard(&mut self, ctx: &Context) {
        let (copy_pgn, new_game, open_pgn, save_pgn) = ctx.input_mut(|i| {
            (
                i.consume_shortcut(&SHORTCUT_COPY_PGN),
                i.consume_shortcut(&SHORTCUT_NEW_GAME),
                i.consume_shortcut(&SHORTCUT_OPEN_PGN),
                i.consume_shortcut(&SHORTCUT_SAVE_PGN),
            )
        });

        if copy_pgn {
            self.copy_pgn();
        }

        if new_game {
            self.session.new_game();
        }

        if open_pgn {
            self.open_pgn();
        }

        if save_pgn {
            self.save_pgn();
        }

        ctx.input(|i| {
            if i.key_pressed(Key::ArrowLeft) {
                self.session.game.go_back();
                self.play_nav_sound();
            }

            if i.key_pressed(Key::ArrowRight) {
                self.session.game.go_forward();
                self.play_nav_sound();
            }

            if i.key_pressed(Key::Home) {
                self.session.game.go_to_start();
            }

            if i.key_pressed(Key::End) {
                self.session.game.go_to_end();
                self.play_nav_sound();
            }

            if i.key_pressed(Key::F) {
                self.flipped = !self.flipped;
            }
        });
    }

    fn play_move_sound(&self, event: SoundEvent) {
        self.play_sound(self.session.final_sound(event));
    }

    fn play_nav_sound(&self) {
        if let Some(sound) = self.session.last_move_sound() {
            self.play_sound(sound);
        }
    }

    fn play_sound(&self, event: SoundEvent) {
        if let Some(audio) = &self.audio {
            audio.play(event);
        }
    }

    fn show_menu_bar(&mut self, ui: &mut Ui) {
        let weak = Palette::new(self.session.settings.dark_theme).text_weak;
        let ctx = ui.ctx().clone();
        let menu_item = |ui: &mut Ui, label: &str, shortcut: Option<&egui::KeyboardShortcut>| {
            let mut button = egui::Button::new(label);
            if let Some(shortcut) = shortcut {
                button = button.shortcut_text(ctx.format_shortcut(shortcut));
            }
            ui.add(button).clicked()
        };

        let section = |ui: &mut Ui, label: &str| {
            ui.label(RichText::new(label).small().color(weak));
        };

        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if menu_item(ui, "New Game", Some(&SHORTCUT_NEW_GAME)) {
                    self.session.new_game();
                    ui.close();
                }
                ui.separator();
                if menu_item(ui, "Open PGN…", Some(&SHORTCUT_OPEN_PGN)) {
                    self.open_pgn();
                    ui.close();
                }
                if menu_item(ui, "Save PGN…", Some(&SHORTCUT_SAVE_PGN)) {
                    self.save_pgn();
                    ui.close();
                }
                if ui
                    .add_enabled(
                        self.pgn_games.len() > 1,
                        egui::Button::new(format!("Games in File ({})…", self.pgn_games.len())),
                    )
                    .clicked()
                {
                    self.show_game_picker = true;
                    ui.close();
                }
                ui.separator();
                if menu_item(ui, "Copy FEN", None) {
                    self.copy_fen();
                    ui.close();
                }
                if menu_item(ui, "Copy PGN", Some(&SHORTCUT_COPY_PGN)) {
                    self.copy_pgn();
                    ui.close();
                }
                if menu_item(ui, "Paste FEN / PGN", None) {
                    self.paste_fen();
                    ui.close();
                }
            });

            ui.menu_button("Game", |ui| {
                section(ui, "Mode");
                if ui
                    .selectable_label(self.session.mode == AppMode::Analyze, "Analyze")
                    .clicked()
                {
                    self.session.stop_search();
                    self.session.mode = AppMode::Analyze;
                    self.session.last_analyzed_fen.clear();
                    self.session.start_analysis();
                    ui.close();
                }
                if ui
                    .selectable_label(self.session.mode == AppMode::Play, "Play vs Engine")
                    .clicked()
                {
                    self.session.stop_search();
                    self.session.mode = AppMode::Play;
                    self.session.engine_lines.clear();
                    if self.session.game.moves.is_empty() {
                        self.session.reset_clock();
                    }
                    ui.close();
                }
                if ui
                    .add_enabled(
                        self.session.mode != AppMode::Setup && !self.session.game.is_game_over(),
                        egui::Button::new("Play from Current Position"),
                    )
                    .on_hover_text("Play the engine from this position, as the side to move")
                    .clicked()
                {
                    self.session.play_from_here();
                    self.flipped = self.session.player_color == PieceColor::Black;
                    ui.close();
                }
                if ui
                    .selectable_label(self.session.mode == AppMode::Setup, "Set Up Position")
                    .clicked()
                {
                    self.session.enter_setup();
                    self.setup_palette = None;
                    ui.close();
                }
                ui.separator();
                section(ui, "Play as");
                if ui
                    .selectable_label(self.session.player_color == PieceColor::White, "White")
                    .clicked()
                {
                    self.session.player_color = PieceColor::White;
                    self.flipped = false;
                    ui.close();
                }
                if ui
                    .selectable_label(self.session.player_color == PieceColor::Black, "Black")
                    .clicked()
                {
                    self.session.player_color = PieceColor::Black;
                    self.flipped = true;
                    ui.close();
                }
                ui.separator();
                section(ui, "Time control (next game)");
                ui.horizontal_wrapped(|ui| {
                    ui.set_max_width(190.0);
                    for (label, _) in clock::PRESETS {
                        if ui
                            .selectable_label(self.session.settings.time_control == *label, *label)
                            .clicked()
                        {
                            self.session.settings.time_control = label.to_string();
                            self.session.settings.save();
                            if self.session.game.moves.is_empty() {
                                self.session.reset_clock();
                            }
                        }
                    }
                });
            });

            ui.menu_button("View", |ui| {
                if ui
                    .add(egui::Button::new("Flip Board").shortcut_text("F"))
                    .clicked()
                {
                    self.flipped = !self.flipped;
                    ui.close();
                }
                let mut engine_arrow = self.session.settings.engine_arrow;
                if ui
                    .checkbox(&mut engine_arrow, "Best-Move Arrow")
                    .on_hover_text("Show the engine's first choice on the board while analyzing")
                    .changed()
                {
                    self.session.settings.engine_arrow = engine_arrow;
                    self.session.settings.save();
                }
                let mut animate = self.session.settings.animate_moves;
                if ui
                    .checkbox(&mut animate, "Animate Moves")
                    .on_hover_text("Slide pieces between squares")
                    .changed()
                {
                    self.session.settings.animate_moves = animate;
                    self.session.settings.save();
                }
                ui.separator();
                section(ui, "Theme");
                if ui
                    .selectable_label(self.session.settings.dark_theme, "Dark")
                    .clicked()
                {
                    self.session.settings.dark_theme = true;
                    self.session.settings.save();
                    ui.close();
                }
                if ui
                    .selectable_label(!self.session.settings.dark_theme, "Light")
                    .clicked()
                {
                    self.session.settings.dark_theme = false;
                    self.session.settings.save();
                    ui.close();
                }
            });

            ui.menu_button("Engine", |ui| {
                if menu_item(ui, "Settings…", None) {
                    self.show_settings = true;
                    ui.close();
                }
                ui.separator();
                let (dot_color, engine_status) = if self.session.engine.is_some() {
                    if self.session.engine_running {
                        (Color32::from_rgb(230, 180, 40), "Analyzing")
                    } else {
                        (Color32::from_rgb(70, 180, 70), "Ready")
                    }
                } else {
                    (Color32::from_rgb(200, 60, 60), "Not connected")
                };
                ui.horizontal(|ui| {
                    ui.label(RichText::new("●").small().color(dot_color));
                    ui.label(RichText::new(engine_status).small().color(weak));
                });

                if self.session.engine.is_none() {
                    ui.label(
                        RichText::new("Set the Stockfish path in Settings")
                            .small()
                            .color(weak),
                    );
                }
            });

            ui.menu_button("Help", |ui| {
                if menu_item(ui, "About Chessy", None) {
                    self.show_about = true;
                    ui.close();
                }
                ui.separator();
                section(ui, "Shortcuts");
                ui.label(RichText::new("← / →   navigate moves").small().color(weak));
                ui.label(
                    RichText::new("Home / End   start / end")
                        .small()
                        .color(weak),
                );

                ui.label(RichText::new("F   flip board").small().color(weak));
                ui.label(
                    RichText::new("Right-drag   draw arrow (Shift, Ctrl, Alt: colours)")
                        .small()
                        .color(weak),
                );
                ui.label(
                    RichText::new("Right-click   mark square")
                        .small()
                        .color(weak),
                );
            });

            // Mode + engine status indicator on the right
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mode_str = match self.session.mode {
                    AppMode::Analyze => "Analysis",
                    AppMode::Play => match self.session.player_color {
                        PieceColor::White => "Play · White",
                        PieceColor::Black => "Play · Black",
                    },
                    AppMode::Setup => "Setup",
                };
                ui.label(RichText::new(mode_str).small().color(weak));
                if self.session.engine.is_none() {
                    ui.label(
                        RichText::new("engine offline")
                            .small()
                            .color(Color32::from_rgb(200, 60, 60)),
                    );
                }
            });
        });
    }

    fn show_settings_window(&mut self, ctx: &Context) {
        let mut engine_path = self.session.settings.engine_path.clone();
        let mut limit_strength = self.session.settings.limit_strength;
        let mut engine_elo = self.session.settings.engine_elo;
        let mut analysis_depth = self.session.settings.analysis_depth;
        let mut movetime_ms = self.session.settings.movetime_ms;
        let mut multipv = self.session.settings.multipv;
        let mut piece_set = self.session.settings.piece_set.clone();
        let mut board_theme = self.session.settings.board_theme.clone();
        let mut show_coordinates = self.session.settings.show_coordinates;
        let piece_sets = available_piece_sets();
        let mut close = false;
        let mut apply = false;
        let palette = Palette::new(self.session.settings.dark_theme);

        egui::Window::new("Settings")
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                settings_section(ui, "Engine", &palette);
                egui::Grid::new("settings_engine")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Path");
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut engine_path).desired_width(240.0),
                            );
                            if ui.button("Browse…").clicked()
                                && let Some(path) = rfd::FileDialog::new().pick_file()
                            {
                                engine_path = path.to_string_lossy().to_string();
                            }
                        });
                        ui.end_row();
                    });

                settings_section(ui, "Strength", &palette);
                egui::Grid::new("settings_strength")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Limit strength");
                        ui.checkbox(&mut limit_strength, "");
                        ui.end_row();

                        ui.label("Preset");
                        ui.horizontal(|ui| {
                            for &(label, elo) in SKILL_PRESETS {
                                let selected = limit_strength && engine_elo == elo;
                                if ui.selectable_label(selected, label).clicked() {
                                    engine_elo = elo;
                                    limit_strength = true;
                                    apply = true;
                                }
                            }
                        });
                        ui.end_row();

                        if limit_strength {
                            ui.label("ELO");
                            ui.add(egui::Slider::new(&mut engine_elo, 800..=3200));
                            ui.end_row();
                        }
                    });

                settings_section(ui, "Analysis", &palette);
                egui::Grid::new("settings_analysis")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Depth");
                        ui.add(egui::Slider::new(&mut analysis_depth, 10..=30));
                        ui.end_row();

                        ui.label("Move time (ms)");
                        ui.add(egui::Slider::new(&mut movetime_ms, 500..=10000));
                        ui.end_row();

                        ui.label("Lines (Multi-PV)");
                        ui.add(egui::Slider::new(&mut multipv, 1..=4));
                        ui.end_row();
                    });

                settings_section(ui, "Appearance", &palette);
                egui::Grid::new("settings_appearance")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("Pieces");
                        if piece_sets.is_empty() {
                            ui.label(
                                egui::RichText::new("No piece sets found in assets/pieces/")
                                    .color(palette.text_weak)
                                    .italics(),
                            );
                        } else {
                            ui.horizontal(|ui| {
                                for set in &piece_sets {
                                    if ui
                                        .selectable_label(piece_set == *set, set.as_str())
                                        .clicked()
                                    {
                                        piece_set = set.clone();
                                    }
                                }
                            });
                        }
                        ui.end_row();

                        ui.label("Board");
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .selectable_label(board_theme.is_empty(), "Auto")
                                .on_hover_text(
                                    "Green with the dark interface, brown with the light one",
                                )
                                .clicked()
                            {
                                board_theme.clear();
                            }
                            for theme in BOARD_THEMES {
                                let selected = board_theme.eq_ignore_ascii_case(theme.name);
                                let (rect, _) = ui.allocate_exact_size(
                                    egui::vec2(20.0, 10.0),
                                    egui::Sense::hover(),
                                );
                                let (left, right) = rect.split_left_right_at_fraction(0.5);
                                ui.painter().rect_filled(left, 0.0, theme.light);
                                ui.painter().rect_filled(right, 0.0, theme.dark);
                                if ui.selectable_label(selected, theme.name).clicked() {
                                    board_theme = theme.name.to_string();
                                }
                            }
                        });
                        ui.end_row();

                        ui.label("Coordinates");
                        ui.checkbox(&mut show_coordinates, "Show");
                        ui.end_row();
                    });

                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.button("Apply & Reconnect").clicked() {
                        apply = true;
                        close = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            });

        self.session.settings.engine_path = engine_path;
        self.session.settings.limit_strength = limit_strength;
        self.session.settings.engine_elo = engine_elo;
        self.session.settings.analysis_depth = analysis_depth;
        self.session.settings.movetime_ms = movetime_ms;
        self.session.settings.multipv = multipv;
        self.session.settings.piece_set = piece_set;
        self.session.settings.board_theme = board_theme;
        self.session.settings.show_coordinates = show_coordinates;

        if close {
            self.show_settings = false;
        }
        if apply {
            self.session.settings.save();
            self.session.reconnect_engine();
            self.session.start_analysis();
            self.piece_textures = PieceTextures::load(&self.session.settings.piece_set);
        }
    }

    fn show_about_window(&mut self, ctx: &Context) {
        let mut open = self.show_about;
        egui::Window::new("About Chessy")
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.heading("Chessy");
                    ui.label("A chess GUI built with Rust + egui + Stockfish");
                    ui.add_space(12.0);
                    ui.separator();
                    ui.add_space(8.0);
                    ui.label("← / → — navigate moves");
                    ui.label("F — flip board");
                    ui.label("Home / End — go to start / end");
                });
            });
        self.show_about = open;
    }

    fn show_review_panel(&mut self, ui: &mut Ui, text_col: Color32) {
        let weak = Palette::new(self.session.settings.dark_theme).text_weak;
        if let Some(progress) = self.session.review_progress() {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    self.session.cancel_review();
                }
                ui.add(
                    egui::ProgressBar::new(progress)
                        .text(format!("Reviewing… {:.0}%", progress * 100.0)),
                );
            });
            return;
        }

        let Some(review) = self.session.current_review() else {
            ui.add_space(2.0);
            let enabled = self.session.engine.is_some() && !self.session.game.moves.is_empty();
            if ui
                .add_enabled(enabled, egui::Button::new("Review Game"))
                .on_hover_text("Have the engine judge every move of this game")
                .on_disabled_hover_text("Needs an engine and at least one move")
                .clicked()
            {
                self.session.start_review();
            }
            return;
        };

        ui.add_space(4.0);
        let gray = weak;
        egui::Grid::new("review_summary")
            .num_columns(5)
            .spacing([10.0, 2.0])
            .show(ui, |ui| {
                for title in ["", "Accuracy", "?!", "?", "??"] {
                    ui.label(RichText::new(title).small().color(gray));
                }
                ui.end_row();
                for (name, color) in [("White", PieceColor::White), ("Black", PieceColor::Black)] {
                    let s = review.summary(color);
                    ui.label(RichText::new(name).small().color(text_col));
                    ui.label(
                        RichText::new(format!("{:.1}%", s.accuracy))
                            .strong()
                            .color(text_col),
                    );
                    for n in [s.inaccuracies, s.mistakes, s.blunders] {
                        ui.label(RichText::new(n.to_string()).color(text_col));
                    }
                    ui.end_row();
                }
            });

        ui.add_space(4.0);
        let jump = show_eval_graph(
            ui,
            &review.white_win(),
            &review.classes(),
            self.session.game.cursor,
        );
        if let Some(idx) = jump
            && idx != self.session.game.cursor
        {
            self.session.game.go_to(idx);
        }
    }

    fn show_play_controls(&mut self, ui: &mut Ui) {
        let weak = Palette::new(self.session.settings.dark_theme).text_weak;
        let player_to_move = self.session.game.positions[self.session.game.moves.len()].turn()
            == self.session.player_color;
        let can_take_back = takeback_plies(self.session.game.moves.len(), player_to_move) > 0;
        let can_act = self.session.players_turn();

        ui.horizontal(|ui| {
            if ui
                .add_enabled(can_take_back, egui::Button::new("Takeback"))
                .on_hover_text("Undo your last move")
                .clicked()
            {
                self.session.takeback();
            }

            if ui
                .add_enabled(
                    can_act && self.session.engine.is_some() && !self.session.waiting_for_hint,
                    egui::Button::new("Hint"),
                )
                .on_hover_text("Show the engine's suggestion for your move")
                .clicked()
            {
                self.session.request_hint();
            }

            if self.session.play_is_over() {
                if ui.button("New Game").clicked() {
                    self.session.new_game();
                }
            } else if self.session.resign_armed {
                if ui
                    .button(RichText::new("Confirm resign").color(Color32::from_rgb(220, 80, 80)))
                    .clicked()
                {
                    self.session.resign();
                }
                if ui.button("Cancel").clicked() {
                    self.session.resign_armed = false;
                }
            } else if ui.button("Resign").clicked() {
                self.session.resign_armed = true;
            }
        });

        let status = if self.session.waiting_for_hint {
            Some("Finding a hint…")
        } else if self.session.waiting_for_bestmove {
            Some("Engine is thinking…")
        } else if self.session.engine.is_none() {
            Some("Engine offline: set its path in Engine → Settings")
        } else {
            None
        };
        if let Some(text) = status {
            ui.label(RichText::new(text).small().italics().color(weak));
        }
    }

    fn show_setup_panel(&mut self, ui: &mut Ui) {
        let weak = Palette::new(self.session.settings.dark_theme).text_weak;
        ui.label(RichText::new("Set Up Position").strong());
        ui.add_space(6.0);

        ui.label(RichText::new("Side to move").small().color(weak));

        ui.horizontal(|ui| {
            if ui
                .selectable_label(self.session.setup_turn == PieceColor::White, "White")
                .clicked()
            {
                self.session.setup_turn = PieceColor::White;
            }

            if ui
                .selectable_label(self.session.setup_turn == PieceColor::Black, "Black")
                .clicked()
            {
                self.session.setup_turn = PieceColor::Black;
            }
        });

        ui.add_space(8.0);

        ui.label(
            RichText::new("Click a piece, then a square")
                .small()
                .color(weak),
        );

        let roles = [
            Role::King,
            Role::Queen,
            Role::Rook,
            Role::Bishop,
            Role::Knight,
            Role::Pawn,
        ];

        for color in [PieceColor::White, PieceColor::Black] {
            ui.horizontal(|ui| {
                for role in roles {
                    let piece = Piece { color, role };
                    let selected = self.setup_palette == Some(piece);
                    let size_px = 30.0 * ui.ctx().pixels_per_point();
                    if let Some(tex) = self.piece_textures.get(ui.ctx(), piece, size_px) {
                        let img = egui::Image::from_texture(egui::load::SizedTexture::new(
                            tex.id(),
                            egui::vec2(30.0, 30.0),
                        ));
                        if ui
                            .add(egui::Button::image(img).selected(selected))
                            .clicked()
                        {
                            self.setup_palette = Some(piece);
                        }
                    }
                }
            });
        }

        ui.add_space(4.0);

        if ui
            .selectable_label(self.setup_palette.is_none(), "Erase (or right-click)")
            .clicked()
        {
            self.setup_palette = None;
        }

        ui.add_space(10.0);
        ui.separator();

        ui.horizontal(|ui| {
            if ui.button("Clear board").clicked() {
                self.session.setup_board = Board::empty();
                self.session.setup_error = None;
            }
            if ui.button("Start position").clicked() {
                self.session.setup_board = Board::new();
                self.session.setup_turn = PieceColor::White;
                self.session.setup_error = None;
            }
        });

        ui.add_space(6.0);

        if ui
            .button(RichText::new("Analyze Position").strong())
            .clicked()
        {
            self.session.analyze_setup_position();
        }

        if let Some(err) = &self.session.setup_error {
            ui.add_space(6.0);
            ui.label(RichText::new(err).color(Color32::from_rgb(220, 80, 80)));
        }
    }

    fn show_promotion_dialog(&mut self, ctx: &Context) {
        let weak = Palette::new(self.session.settings.dark_theme).text_weak;
        let Some((from, to)) = self.interaction.pending_promotion else {
            return;
        };
        let mut chosen_role: Option<Role> = None;

        let color = self.session.game.current_position().turn();
        let mut cancelled = ctx.input(|i| i.key_pressed(Key::Escape));

        egui::Window::new("Promote Pawn")
            .resizable(false)
            .collapsible(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    for role in [Role::Queen, Role::Rook, Role::Bishop, Role::Knight] {
                        let name = match role {
                            Role::Queen => "Queen",
                            Role::Rook => "Rook",
                            Role::Bishop => "Bishop",
                            Role::Knight => "Knight",
                            _ => unreachable!(),
                        };
                        let piece = Piece { color, role };
                        let size_px = 56.0 * ui.ctx().pixels_per_point();
                        let clicked = match self.piece_textures.get(ui.ctx(), piece, size_px) {
                            Some(tex) => {
                                let img = egui::Image::from_texture(egui::load::SizedTexture::new(
                                    tex.id(),
                                    egui::vec2(56.0, 56.0),
                                ));
                                ui.add(egui::Button::image(img))
                                    .on_hover_text(name)
                                    .clicked()
                            }
                            None => ui.button(name).clicked(),
                        };
                        if clicked {
                            chosen_role = Some(role);
                        }
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        cancelled = true;
                    }
                    ui.label(RichText::new("Esc").small().color(weak));
                });
            });

        if cancelled && chosen_role.is_none() {
            self.interaction.pending_promotion = None;
            return;
        }

        if let Some(role) = chosen_role {
            if let Some(event) = try_make_promotion_move(&mut self.session.game, from, to, role) {
                self.play_move_sound(event);
            }
            self.interaction.pending_promotion = None;
        }
    }
}

impl eframe::App for ChessyApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        self.handle_keyboard(&ctx);
        for sound in self.session.update(ctx.input(|i| i.time)) {
            self.play_sound(sound);
        }
        self.interaction.sync(self.session.game.current_position());

        if self.applied_theme != Some(self.session.settings.dark_theme) {
            theme::apply(&ctx, self.session.settings.dark_theme);
            self.applied_theme = Some(self.session.settings.dark_theme);
        }
        let palette = Palette::new(self.session.settings.dark_theme);

        // Settings, about, and promotion dialog windows
        if self.show_settings {
            self.show_settings_window(&ctx);
        }
        if self.show_about {
            self.show_about_window(&ctx);
        }
        if self.interaction.pending_promotion.is_some() {
            self.show_promotion_dialog(&ctx);
        }
        if self.show_game_picker {
            let picked = show_game_picker(
                &ctx,
                &self.pgn_games,
                &mut self.pgn_filter,
                &mut self.show_game_picker,
                self.pgn_current,
            );
            if let Some(idx) = picked {
                self.pick_game(idx);
            }
        }

        egui::Panel::top("menu_bar").show_inside(ui, |ui| {
            self.show_menu_bar(ui);
        });

        let panel_frame = egui::Frame::new()
            .fill(palette.panel)
            .inner_margin(egui::Margin::same(12));
        egui::Panel::right("right_panel")
            .default_size(288.0)
            .min_size(220.0)
            .resizable(false)
            .frame(panel_frame)
            .show_inside(ui, |ui| {
                if self.session.mode == AppMode::Setup {
                    self.show_setup_panel(ui);
                    return;
                }

                // Game info
                let white = self
                    .session
                    .game
                    .headers
                    .get("White")
                    .map(|s| s.as_str())
                    .unwrap_or("?");
                let black = self
                    .session
                    .game
                    .headers
                    .get("Black")
                    .map(|s| s.as_str())
                    .unwrap_or("?");
                let text_col = palette.text;

                let clock = self.session.clock.clone();
                let start_board = self.session.game.start_position().board();
                let board = self.session.game.current_position().board();
                let white_lost = captured_pieces(start_board, board, PieceColor::White);
                let black_lost = captured_pieces(start_board, board, PieceColor::Black);
                let balance = material_balance(board);

                for (name, side, lost, advantage) in [
                    (black, PieceColor::Black, &white_lost, -balance),
                    (white, PieceColor::White, &black_lost, balance),
                ] {
                    ui.horizontal(|ui| {
                        let (dot, _) =
                            ui.allocate_exact_size(egui::Vec2::splat(12.0), egui::Sense::hover());
                        let fill = if side == PieceColor::White {
                            Color32::WHITE
                        } else {
                            Color32::from_gray(25)
                        };
                        ui.painter().circle(
                            dot.center(),
                            5.5,
                            fill,
                            egui::Stroke::new(1.0_f32, palette.text_weak),
                        );
                        ui.label(RichText::new(name).color(text_col).strong().size(15.0));
                        show_clock(ui, clock.as_ref(), side, text_col);
                    });
                    if lost.is_empty() && advantage <= 0 {
                        continue;
                    }
                    ui.horizontal(|ui| {
                        ui.add_space(18.0);
                        show_captured(ui, &self.piece_textures, !side, lost, advantage, &palette);
                    });
                }

                if let Some(opening) = OpeningBook::builtin().lookup(&self.session.game) {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(&opening.eco)
                                .small()
                                .strong()
                                .color(palette.accent),
                        );
                        ui.label(
                            RichText::new(&opening.name)
                                .small()
                                .color(palette.text_weak),
                        );
                    })
                    .response
                    .on_hover_text("Opening");
                }

                ui.separator();

                // Eval bar + analysis lines
                if self.session.mode == AppMode::Analyze && !self.session.engine_lines.is_empty() {
                    let pos = self.session.game.current_position().clone();
                    show_analysis_panel(
                        ui,
                        &self.session.engine_lines,
                        &pos,
                        self.session.settings.dark_theme,
                    );
                }

                if self.session.mode == AppMode::Analyze {
                    self.show_review_panel(ui, text_col);
                }

                if self.session.mode == AppMode::Play {
                    self.show_play_controls(ui);
                }

                ui.separator();

                // Navigation buttons
                ui.horizontal(|ui| {
                    if ui.button("|◀").clicked() {
                        self.session.game.go_to_start();
                    }
                    if ui.button("◀").clicked() {
                        self.session.game.go_back();
                        self.play_nav_sound();
                    }
                    if ui.button("▶").clicked() {
                        self.session.game.go_forward();
                        self.play_nav_sound();
                    }
                    if ui.button("▶|").clicked() {
                        self.session.game.go_to_end();
                        self.play_nav_sound();
                    }
                    if ui.button("⟳").on_hover_text("Flip board").clicked() {
                        self.flipped = !self.flipped;
                    }
                });

                ui.separator();

                // Move list
                let available = ui.available_size();
                ui.allocate_ui(available, |ui| {
                    let classes = self.session.current_review().map(Review::classes);
                    if show_moves_panel(ui, &mut self.session.game, &palette, classes.as_deref()) {
                        self.play_nav_sound();
                    }
                });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(palette.background))
            .show_inside(ui, |ui| {
                // Status message (not shown while editing a position)
                let outcome = match (self.session.resigned, self.session.flagged()) {
                    (Some(PieceColor::White), _) => Some("White resigned · Black wins".to_string()),
                    (Some(PieceColor::Black), _) => Some("Black resigned · White wins".to_string()),
                    (None, Some(PieceColor::White)) => {
                        Some("White lost on time · Black wins".to_string())
                    }
                    (None, Some(PieceColor::Black)) => {
                        Some("Black lost on time · White wins".to_string())
                    }
                    (None, None) => self.session.game.outcome_string(),
                };
                if self.session.mode != AppMode::Setup
                    && let Some(outcome) = outcome
                {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(outcome)
                                .color(Color32::from_rgb(220, 180, 50))
                                .font(FontId::proportional(16.0))
                                .strong(),
                        );
                    });
                }

                let board_style = self.board_style();
                let available = ui.available_rect_before_wrap();
                let bar_space = if self.session.mode == AppMode::Setup {
                    0.0
                } else {
                    EVAL_BAR_WIDTH + EVAL_BAR_GAP
                };
                let board_size =
                    (available.width().min(available.height()) - 2.0 * BOARD_MARGIN - bar_space)
                        .max(80.0);
                let group_width = board_size + bar_space;
                let board_rect = egui::Rect::from_min_size(
                    egui::pos2(
                        available.center().x - group_width / 2.0 + bar_space,
                        available.center().y - board_size / 2.0,
                    ),
                    egui::Vec2::splat(board_size),
                );

                if self.session.mode == AppMode::Setup {
                    ui.scope_builder(egui::UiBuilder::new().max_rect(board_rect), |ui| {
                        SetupBoardWidget::new(
                            &mut self.session.setup_board,
                            self.flipped,
                            board_style,
                            self.setup_palette,
                            &self.piece_textures,
                        )
                        .show(ui);
                    });

                    return;
                }

                let bar_rect = egui::Rect::from_min_size(
                    egui::pos2(board_rect.min.x - bar_space, board_rect.min.y),
                    egui::vec2(EVAL_BAR_WIDTH, board_size),
                );
                show_eval_bar(
                    ui,
                    bar_rect,
                    self.session.eval_score.as_ref(),
                    self.flipped,
                    &palette,
                );

                let is_interactive = match self.session.mode {
                    AppMode::Analyze => true,
                    AppMode::Play => {
                        !self.session.waiting_for_bestmove
                            && !self.session.play_is_over()
                            && self.session.game.at_end()
                    }
                    AppMode::Setup => unreachable!(),
                };

                let hint = self
                    .session
                    .hint
                    .as_ref()
                    .filter(|(_, _, fen)| *fen == self.session.game.current_fen())
                    .map(|(from, to, _)| (*from, *to));

                let engine_arrow = (self.session.mode == AppMode::Analyze
                    && self.session.settings.engine_arrow)
                    .then(|| self.session.engine_lines.first())
                    .flatten()
                    .and_then(|line| line.pv.first())
                    .and_then(|uci| uci_squares(uci));

                let mut move_sound = None;
                ui.scope_builder(egui::UiBuilder::new().max_rect(board_rect), |ui| {
                    move_sound = BoardWidget::new(
                        &mut self.session.game,
                        self.flipped,
                        board_style,
                        is_interactive,
                        &mut self.interaction,
                        &self.piece_textures,
                    )
                    .with_hint(hint)
                    .with_engine_arrow(engine_arrow)
                    .with_animation(self.session.settings.animate_moves)
                    .show(ui);
                });
                if let Some(event) = move_sound {
                    self.play_move_sound(event);
                }
            });

        // Something above changed the position: act on it without waiting for input.
        if self.session.needs_update() {
            ctx.request_repaint();
        }
        if self
            .session
            .clock
            .as_ref()
            .is_some_and(|c| c.running().is_some())
        {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }
}

fn settings_section(ui: &mut Ui, title: &str, palette: &Palette) {
    ui.add_space(10.0);
    ui.label(RichText::new(title).strong().color(palette.accent));
    ui.add_space(2.0);
}

fn show_clock(ui: &mut Ui, clock: Option<&Clock>, color: PieceColor, text_col: Color32) {
    let Some(clock) = clock else { return };
    let ms = clock.remaining_ms(color);
    let running = clock.running() == Some(color);

    let (fg, bg) = if clock.flagged() == Some(color) || (running && ms < 10_000) {
        (Color32::WHITE, Color32::from_rgb(190, 50, 50))
    } else if running {
        (Color32::BLACK, Color32::from_rgb(235, 235, 235))
    } else {
        (text_col, Color32::TRANSPARENT)
    };

    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        egui::Frame::new()
            .fill(bg)
            .corner_radius(3.0)
            .inner_margin(egui::Margin::symmetric(6, 1))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(format_clock(ms))
                        .font(FontId::monospace(15.0))
                        .color(fg)
                        .strong(),
                );
            });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const ELO_MIN: u32 = 800;
    const ELO_MAX: u32 = 3200;

    #[test]
    fn skill_presets_all_within_slider_range() {
        for &(label, elo) in SKILL_PRESETS {
            assert!(
                (ELO_MIN..=ELO_MAX).contains(&elo),
                "preset '{label}' ELO {elo} is outside slider range {ELO_MIN}..={ELO_MAX}"
            );
        }
    }

    #[test]
    fn skill_presets_elos_are_unique() {
        let elos: Vec<u32> = SKILL_PRESETS.iter().map(|&(_, e)| e).collect();
        let mut seen = std::collections::HashSet::new();
        for elo in &elos {
            assert!(seen.insert(elo), "duplicate ELO {elo} in SKILL_PRESETS");
        }
    }

    #[test]
    fn skill_presets_labels_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for &(label, _) in SKILL_PRESETS {
            assert!(
                seen.insert(label),
                "duplicate label '{label}' in SKILL_PRESETS"
            );
        }
    }

    #[test]
    fn skill_presets_sorted_ascending() {
        let elos: Vec<u32> = SKILL_PRESETS.iter().map(|&(_, e)| e).collect();
        let mut sorted = elos.clone();
        sorted.sort_unstable();
        assert_eq!(
            elos, sorted,
            "SKILL_PRESETS must be ordered by ascending ELO"
        );
    }

    #[test]
    fn skill_presets_expected_tiers() {
        let map: std::collections::HashMap<&str, u32> = SKILL_PRESETS.iter().copied().collect();
        assert_eq!(map.get("Beginner").copied(), Some(800));
        assert_eq!(map.get("Casual").copied(), Some(1200));
        assert_eq!(map.get("Intermediate").copied(), Some(1600));
        assert_eq!(map.get("Advanced").copied(), Some(2000));
        assert_eq!(map.get("Strong").copied(), Some(2400));
    }
}
