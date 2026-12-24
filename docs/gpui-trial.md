# GPUI trial

Should Chessy move from egui to GPUI? The trial is `spikes/gpui-board/`: the
board, engine lines and a few widgets drawn with GPUI 0.3.0 (through
`gpui-kit` 1.1.0) on the same `GameSession` as the app. It is throwaway code
and is not part of the app's build, CI or releases.

    cargo run --release --manifest-path spikes/gpui-board/Cargo.toml [game.pgn]

Run it from the repository root. It needs a recent stable Rust: 1.97 fails,
1.101.0 works. `GPUI_BOARD_STATS=1` prints frame counts.

## Measurements

Taken on Linux in a container **without a GPU**, so all drawing ran on the CPU.
Good for comparing the two, not for predicting real numbers.

| | egui before | egui now | egui now, evaluation bar not animated | GPUI |
|---|---|---|---|---|
| App CPU, deep analysis (one core = 100%) | 223% | 18–38% | 4% | 3% |
| Frames drawn in 15 s of analysis | not counted | 177–229 | 29–31 | 32–33 |
| CPU time per frame | not counted | 23–24 ms | 23–25 ms | 16–18 ms |
| Memory while analyzing | 138 MB | 164 MB | not measured | 178 MB |
| Binary size | 31.5 MB | 31.5 MB | same | 51.7 MB |
| Clean release build, 4 cores | 2 min 48 s | same | same | 5 min 31 s |

- The GPUI version draws less: no menu bar, evaluation bar, move table or
  opening name. Its lower cost per frame is at least partly that.
- "egui before" was measured from the starting position, the rest mostly from a
  longer game, so its memory is not directly comparable.
- Most of egui's remaining CPU use is the evaluation bar, which animates for a
  quarter of a second after every change in the score.

## What worked

Board, pieces, highlights, straight and knight arrows, click and drag moves,
slide animation, engine play, live engine lines, switches and a slider all
worked without patching GPUI. The game logic was reused unchanged.

## Problems met

- GPUI follows the newest stable Rust and does not declare a minimum version,
  so an older compiler fails with an unclear error deep in the build.
- There is no frame loop: every change must redraw explicitly.
- Images must be converted to BGRA with straight alpha.

## Not tested

macOS, Windows, Wayland and any real graphics card.

## Decision

Pending a run on a real computer. On performance alone: **no-go**, it is close
to a tie once the evaluation bar is accounted for. It remains reasonable as a
way to learn GPUI, and nothing met so far would block it.
