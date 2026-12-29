//! Turns board input (clicks, drops, UCI strings) into moves, independent of the UI toolkit.

use shakmaty::{Chess, Color as PieceColor, Move, Position, Rank, Role, Square};

use super::Game;
use crate::audio::SoundEvent;

fn own_piece_at(game: &Game, sq: Square) -> Option<Square> {
    let pos = game.current_position();
    let piece = pos.board().piece_at(sq)?;
    (piece.color == pos.turn()).then_some(sq)
}

pub fn handle_click(
    game: &mut Game,
    selected: &mut Option<Square>,
    sq: Square,
    pending_promotion: &mut Option<(Square, Square)>,
) -> Option<SoundEvent> {
    let Some(from) = *selected else {
        *selected = own_piece_at(game, sq);
        return None;
    };

    if from == sq {
        *selected = None;
        return None;
    }

    if is_promotion_move(game, from, sq) {
        *pending_promotion = Some((from, sq));
        *selected = None;
        return None;
    }

    let sound = try_make_move(game, from, sq);

    if sound.is_some() {
        *selected = None;
        return sound;
    }

    *selected = own_piece_at(game, sq);
    None
}

/// shakmaty encodes castling as "king takes own rook"; this returns the
/// king's real destination (g1, c1, g8, c8) instead.
pub fn king_destination(m: &Move) -> Square {
    match (m, m.castling_side()) {
        (Move::Castle { king, .. }, Some(side)) => {
            side.king_to(PieceColor::from_white(king.rank() == Rank::First))
        }
        _ => m.to(),
    }
}

fn lands_on(m: &Move, to: Square) -> bool {
    m.to() == to || king_destination(m) == to
}

pub fn is_promotion_move(game: &Game, from: Square, to: Square) -> bool {
    game.current_position().legal_moves().iter().any(|m| {
        m.from() == Some(from)
            && m.to() == to
            && matches!(
                m,
                Move::Normal {
                    promotion: Some(_),
                    ..
                }
            )
    })
}

pub fn sound_for_move(m: &Move, resulting_pos: &Chess) -> SoundEvent {
    if resulting_pos.is_checkmate() {
        return SoundEvent::Checkmate;
    }

    if resulting_pos.is_stalemate() || resulting_pos.is_insufficient_material() {
        return SoundEvent::Draw;
    }

    if m.capture().is_some() || m.is_en_passant() {
        return SoundEvent::Capture;
    }

    SoundEvent::Move
}

pub fn try_make_promotion_move(
    game: &mut Game,
    from: Square,
    to: Square,
    role: Role,
) -> Option<SoundEvent> {
    let legals = game.current_position().legal_moves();
    let m = legals.iter().find(|m| {
        m.from() == Some(from)
            && m.to() == to
            && matches!(m, Move::Normal { promotion: Some(r), .. } if *r == role)
    })?;
    let m = *m;
    game.make_move(m).ok()?;
    Some(sound_for_move(&m, game.current_position()))
}

pub fn try_make_move(game: &mut Game, from: Square, to: Square) -> Option<SoundEvent> {
    let legals = game.current_position().legal_moves();
    let m = legals.iter().find(|m| {
        m.from() == Some(from)
            && lands_on(m, to)
            && !matches!(
                m,
                Move::Normal {
                    promotion: Some(_),
                    ..
                }
            )
    })?;
    let m = *m;
    game.make_move(m).ok()?;
    Some(sound_for_move(&m, game.current_position()))
}

pub fn uci_squares(uci: &str) -> Option<(Square, Square)> {
    let from = uci.get(0..2)?.parse().ok()?;
    let to = uci.get(2..4)?.parse().ok()?;
    (from != to).then_some((from, to))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_promotion_move_detects_pawn_to_last_rank() {
        let game = Game::from_fen("8/P7/8/8/8/8/8/k6K w - - 0 1").expect("valid fen");
        assert!(is_promotion_move(&game, Square::A7, Square::A8));
        // A king step is not a promotion.
        assert!(!is_promotion_move(&game, Square::H1, Square::H2));
    }

    #[test]
    fn try_make_move_executes_legal_and_rejects_illegal() {
        let mut game = Game::new();
        assert!(try_make_move(&mut game, Square::E2, Square::E4).is_some());
        assert_eq!(game.cursor, 1);

        let mut game2 = Game::new();
        assert!(try_make_move(&mut game2, Square::E2, Square::E5).is_none());
        assert_eq!(game2.cursor, 0);
    }

    #[test]
    fn try_make_promotion_move_promotes_to_chosen_role() {
        let mut game = Game::from_fen("8/P7/8/8/8/8/8/k6K w - - 0 1").expect("valid fen");
        assert!(try_make_promotion_move(&mut game, Square::A7, Square::A8, Role::Queen).is_some());
        assert_eq!(game.cursor, 1);
        assert_eq!(game.san, vec!["a8=Q+"]);
    }

    fn pos_from_fen(fen: &str) -> Chess {
        use shakmaty::fen::Fen;
        let f: Fen = fen.parse().unwrap();
        f.into_position(shakmaty::CastlingMode::Standard).unwrap()
    }

    #[test]
    fn sound_for_move_regular_move() {
        let pos = Chess::default();
        let m = pos
            .legal_moves()
            .into_iter()
            .find(|m| m.from() == Some(Square::E2) && m.to() == Square::E4)
            .unwrap();
        let mut next = pos.clone();
        next.play_unchecked(m);
        assert!(matches!(sound_for_move(&m, &next), SoundEvent::Move));
    }

    #[test]
    fn sound_for_move_capture() {
        // White pawn on e4 can capture black pawn on d5
        let pos = pos_from_fen("rnbqkbnr/ppp1pppp/8/3p4/4P3/8/PPPP1PPP/RNBQKBNR w KQkq - 0 2");
        let m = pos
            .legal_moves()
            .into_iter()
            .find(|m| m.from() == Some(Square::E4) && m.to() == Square::D5)
            .unwrap();
        let mut next = pos.clone();
        next.play_unchecked(m);
        assert!(matches!(sound_for_move(&m, &next), SoundEvent::Capture));
    }

    #[test]
    fn sound_for_move_check_plays_move_sound() {
        // Check plays Move sound (no dedicated check sound in standard theme)
        let pos = pos_from_fen("4k3/8/8/8/8/8/8/4K2Q w - - 0 1");
        let m = pos
            .legal_moves()
            .into_iter()
            .find(|m| m.from() == Some(Square::H1) && m.to() == Square::H8)
            .unwrap();
        let mut next = pos.clone();
        next.play_unchecked(m);
        assert!(next.is_check(), "expected resulting position to be check");
        assert!(matches!(sound_for_move(&m, &next), SoundEvent::Move));
    }

    #[test]
    fn sound_for_move_checkmate() {
        let pos = pos_from_fen("rnbqkbnr/pppp1ppp/8/4p3/6P1/5P2/PPPPP2P/RNBQKBNR b KQkq - 0 2");
        let m = pos
            .legal_moves()
            .into_iter()
            .find(|m| m.from() == Some(Square::D8) && m.to() == Square::H4)
            .unwrap();
        let mut next = pos.clone();
        next.play_unchecked(m);
        assert!(next.is_checkmate(), "expected checkmate");
        assert!(matches!(sound_for_move(&m, &next), SoundEvent::Checkmate));
    }

    #[test]
    fn sound_for_move_stalemate() {
        // Qb6-c7 stalemates the black king on a8 (Ka6 covers a7/b7, Qc7 covers b8)
        let pos = pos_from_fen("k7/8/KQ6/8/8/8/8/8 w - - 0 1");
        let m = pos
            .legal_moves()
            .into_iter()
            .find(|m| m.from() == Some(Square::B6) && m.to() == Square::C7)
            .unwrap();
        let mut next = pos.clone();
        next.play_unchecked(m);
        assert!(next.is_stalemate(), "expected stalemate");
        assert!(matches!(sound_for_move(&m, &next), SoundEvent::Draw));
    }

    const CASTLE_BOTH: &str = "r3k2r/8/8/8/8/8/8/R3K2R w KQkq - 0 1";

    #[test]
    fn castles_by_moving_king_two_squares() {
        let mut game = Game::from_fen(CASTLE_BOTH).expect("valid fen");
        assert!(try_make_move(&mut game, Square::E1, Square::G1).is_some());
        assert_eq!(game.san, vec!["O-O"]);

        assert!(try_make_move(&mut game, Square::E8, Square::C8).is_some());
        assert_eq!(game.san, vec!["O-O", "O-O-O"]);
    }

    #[test]
    fn castles_by_moving_king_onto_rook() {
        let mut game = Game::from_fen(CASTLE_BOTH).expect("valid fen");
        assert!(try_make_move(&mut game, Square::E1, Square::A1).is_some());
        assert_eq!(game.san, vec!["O-O-O"]);
    }

    #[test]
    fn king_step_next_to_castling_square_is_still_a_king_move() {
        let mut game = Game::from_fen(CASTLE_BOTH).expect("valid fen");
        assert!(try_make_move(&mut game, Square::E1, Square::F1).is_some());
        assert_eq!(game.san, vec!["Kf1"]);
    }

    #[test]
    fn castling_hint_is_on_the_kings_destination() {
        let game = Game::from_fen(CASTLE_BOTH).expect("valid fen");
        let dests: Vec<Square> = game
            .current_position()
            .legal_moves()
            .iter()
            .filter(|m| m.from() == Some(Square::E1))
            .map(king_destination)
            .collect();
        assert!(dests.contains(&Square::G1));
        assert!(dests.contains(&Square::C1));
        assert!(!dests.contains(&Square::H1));
        assert!(!dests.contains(&Square::A1));
    }

    #[test]
    fn no_castling_through_the_click_when_it_is_illegal() {
        let mut game = Game::from_fen("4kr2/8/8/8/8/8/8/R3K2R w KQ - 0 1").expect("valid fen");
        assert!(try_make_move(&mut game, Square::E1, Square::G1).is_none());
        assert_eq!(game.cursor, 0);
    }

    #[test]
    fn uci_squares_parses_plain_and_promotion_moves() {
        assert_eq!(uci_squares("e2e4"), Some((Square::E2, Square::E4)));
        assert_eq!(uci_squares("e7e8q"), Some((Square::E7, Square::E8)));
        assert_eq!(uci_squares("e1g1"), Some((Square::E1, Square::G1)));
    }

    #[test]
    fn uci_squares_rejects_garbage() {
        assert_eq!(uci_squares(""), None);
        assert_eq!(uci_squares("e2"), None);
        assert_eq!(uci_squares("z9e4"), None);
        assert_eq!(uci_squares("0000"), None);
        assert_eq!(uci_squares("e2e2"), None);
    }
}
