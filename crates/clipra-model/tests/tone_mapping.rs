//! The mobile `ToneMappingTest`: HDR to SDR against the SDR colour of every patch and every step
//! of the ramp on the two HDR test cards (`tests/golden/hdr/`), computed in double precision from
//! the cards' code values.
//!
//! `fixtures/hdr-to-sdr.tsv` is mobile's: its `scripts/goldens/hdr_cards.py` made it with this
//! repository's `scripts/goldens/hdr_tone_map.py`, and says how to make it again.
//!
//! Half a level is well above what `f32` loses (0.13 at most) and below every mistake tried:
//! gamma 2.2 for 2.4, a curve on each channel, colours outside BT.709 clipped, SDR white at
//! 200 cd/m².

use clipra_model::tone_mapping::{HdrSignal, HdrTransfer, ToneMapping};

const TOLERANCE: f32 = 0.5;

/// One spot of a card: its 10-bit code values and its SDR colours, in levels.
struct Spot {
    transfer: HdrTransfer,
    part: &'static str,
    code: [f32; 3],
    from_bt2020: [f32; 3],
    from_bt709: [f32; 3],
}

fn spots() -> Vec<Spot> {
    include_str!("fixtures/hdr-to-sdr.tsv")
        .lines()
        .skip(1)
        .map(|line| {
            let cells: Vec<&str> = line.split('\t').collect();
            let numbers = |at: usize| [0, 1, 2].map(|i| cells[at + i].parse().unwrap());
            Spot {
                transfer: if cells[0] == "hlg" {
                    HdrTransfer::Hlg
                } else {
                    HdrTransfer::Pq
                },
                part: cells[1],
                code: numbers(2),
                from_bt2020: numbers(5),
                from_bt709: numbers(8),
            }
        })
        .collect()
}

/// The R'G'B' of 10-bit limited range Y'CbCr (BT.2020, non-constant luminance).
fn signal(code: [f32; 3]) -> [f32; 3] {
    let (kr, kg, kb) = (0.2627f32, 0.6780f32, 0.0593f32);
    let y = (code[0] - 64.0) / 876.0;
    let u = (code[1] - 512.0) / 896.0;
    let v = (code[2] - 512.0) / 896.0;
    [
        y + 2.0 * (1.0 - kr) * v,
        y - 2.0 * kb * (1.0 - kb) / kg * u - 2.0 * kr * (1.0 - kr) / kg * v,
        y + 2.0 * (1.0 - kb) * u,
    ]
    .map(|x| x.clamp(0.0, 1.0))
}

/// How far the worst channel of `spot` is from the table's, in levels.
fn off(spot: &Spot, hdr: HdrSignal) -> f32 {
    let expected = if hdr.bt2020 {
        spot.from_bt2020
    } else {
        spot.from_bt709
    };
    let actual = ToneMapping::to_sdr(signal(spot.code), hdr);
    (0..3)
        .map(|i| (actual[i] * 255.0 - expected[i]).abs())
        .fold(0.0, f32::max)
}

fn check(transfer: HdrTransfer, bt2020: bool) {
    let hdr = HdrSignal { transfer, bt2020 };
    let spots = spots();
    for part in ["patch", "ramp"] {
        let (spot, off) = spots
            .iter()
            .filter(|s| s.transfer == transfer && s.part == part)
            .map(|s| (s, off(s, hdr)))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        println!("{hdr:?}, {part}: at most {off} levels off");
        assert!(
            off <= TOLERANCE,
            "{hdr:?}, {part} {:?}: {off} levels off",
            spot.code
        );
    }
}

#[test]
fn the_table_holds_both_cards() {
    let spots = spots();
    for transfer in [HdrTransfer::Hlg, HdrTransfer::Pq] {
        let count = |part| {
            spots
                .iter()
                .filter(|s| s.transfer == transfer && s.part == part)
                .count()
        };
        assert_eq!(40, count("patch"));
        assert_eq!(160, count("ramp"));
    }
}

#[test]
fn hlg_comes_out_as_the_table_says() {
    check(HdrTransfer::Hlg, true);
}

#[test]
fn pq_comes_out_as_the_table_says() {
    check(HdrTransfer::Pq, true);
}

#[test]
fn hlg_in_bt709_keeps_its_primaries() {
    check(HdrTransfer::Hlg, false);
}

#[test]
fn pq_in_bt709_keeps_its_primaries() {
    check(HdrTransfer::Pq, false);
}
