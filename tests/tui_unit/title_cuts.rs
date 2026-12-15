//! Narrow and wide title cuts, including the fullscreen preference for movie years.
use super::*;

#[test]
fn title_cuts_keep_logical_tokens_whole() {
    for (title, width, quality, expected) in [
        ("1917.2019.1080p.BluRay.x264-GRP", 8, false, "1917…"),
        ("1917.2019.1080p.BluRay.x264-GRP", 12, false, "1917…-GRP"),
        (
            "Toy.Story.4.2019.1080p.BluRay.x264-GRP",
            16,
            false,
            "Toy.Story.4…-GRP",
        ),
        (
            "Toy.Story.4.2019.1080p.BluRay.x264-GRP",
            12,
            true,
            "Toy…2019-GRP",
        ),
        (
            "Apollo.13.1995.1080p.BluRay.x264-GRP",
            16,
            false,
            "Apollo.13…-GRP",
        ),
        (
            "Apollo.13.1995.1080p.BluRay.x264-GRP",
            12,
            false,
            "Apollo…-GRP",
        ),
        ("2012.2009.1080p.BluRay-GRP", 15, false, "2012…BluRay-GRP"),
        ("2012.2009.1080p.BluRay-GRP", 12, false, "2012…-GRP"),
        (
            "Show.S01E01.2024.10.5.720p-GRP",
            22,
            false,
            "Show.S01E01.2024…-GRP",
        ),
        (
            "Robot 2.0 (2018) 1080p BluRay-GRP",
            25,
            false,
            "Robot…(2018) BluRay-GRP",
        ),
        (
            "Robot 2.0 (2018) 1080p BluRay-GRP",
            19,
            false,
            "Robot…BluRay-GRP",
        ),
        (
            "Robot 2 0 2018 1080p BluRay x264-GRP",
            23,
            false,
            "Robot…2018 BluRay-GRP",
        ),
        (
            "Robot 2 0 2018 1080p BluRay x264-GRP",
            12,
            false,
            "Robot…-GRP",
        ),
        (
            "Robot 2 0 2018 1080p BluRay x264-GRP",
            16,
            true,
            "Robot…2018-GRP",
        ),
        (
            "Show S01E01 Part 1 2 1080p WEB-DL-GRP",
            17,
            false,
            "Show S01E01…-GRP",
        ),
        (
            "Show S01E01 Part 1 2 1080p WEB-DL-GRP",
            10,
            true,
            "Show…-GRP",
        ),
        (
            "American Horror Story S13E03 1080P PROPER AMZN WEB DL DDP5 1 X265 POOTLED",
            46,
            false,
            "American Horror Story S13E03…WEB DL POOTLED",
        ),
        (
            "Dune: Part Two 2024 1080p AMZN WEB-DL DDP5 1 Atmos H 264-FLUX",
            21,
            false,
            "Dune: Part Two…-FLUX",
        ),
        (
            "Dune: Part Two 2024 1080p AMZN WEB-DL DDP5 1 Atmos H 264-FLUX",
            45,
            false,
            "Dune: Part Two 2024 AMZN WEB-DL…H 264-FLUX",
        ),
        (
            "Dune: Part Two 2024 1080p AMZN WEB-DL DDP5 1 Atmos H 264-FLUX",
            46,
            false,
            "Dune: Part Two 2024 AMZN WEB-DL…H 264-FLUX",
        ),
        ("Show.2024.Blu-Ray.GRP1", 13, false, "Show…GRP1"),
        (
            "Fixture.Show.2024.Dolby.Vision.A",
            25,
            false,
            "Fixture…Dolby.Vision.A",
        ),
        (
            "Movie 2019 1080p BluRay TrueHD 7 1 Atmos x264-GRP",
            30,
            false,
            "Movie 2019 BluRay…x264-GRP",
        ),
        (
            "Ocean's 8 2018 1080p WEB DL DD5 1 H 264-GRP",
            30,
            false,
            "Ocean's 8 2018 WEB DL…-GRP",
        ),
        (
            "Ocean's 8 2018 1080p WEB DL DD5 1 H 264-GRP",
            16,
            true,
            "Ocean's…2018-GRP",
        ),
        (
            "Movie 2019 1080p BluRay DTS-HD MA 5 1 x264-GRP",
            30,
            false,
            "Movie 2019 BluRay…x264-GRP",
        ),
        (
            "Movie 2019 1080p BluRay DTS-HD MA 5 1 x264-GRP",
            18,
            true,
            "Movie 2019-GRP",
        ),
        (
            "Movie 2019 2160p BluRay TrueHD Atmos 7 1 2 HEVC-GRP",
            28,
            false,
            "Movie 2019 BluRay…HEVC-GRP",
        ),
        (
            "Movie 2019 2160p BluRay TrueHD Atmos 7 1 2 HEVC-GRP",
            23,
            false,
            "Movie 2019 BluRay…-GRP",
        ),
        (
            "Movie 2019 2160p BluRay TrueHD Atmos 7 1 2 HEVC-GRP",
            16,
            true,
            "Movie 2019-GRP",
        ),
        (
            "Movie.2019.2160p.BluRay.TrueHD.Atmos.7.1.2.HEVC-GRP",
            27,
            false,
            "Movie.2019.BluRay…HEVC-GRP",
        ),
        (
            "Movie.2019.2160p.BluRay.DTS-X.7.1.4.HEVC-GRP",
            27,
            false,
            "Movie.2019.BluRay…HEVC-GRP",
        ),
        (
            "Movie.2019.2160p.BluRay.DTS-X.7.1.4.HEVC-GRP",
            20,
            true,
            "Movie.2019-GRP",
        ),
        (
            "Movie 2019 1080p BluRay DTS 6 1 x264-GRP",
            25,
            false,
            "Movie 2019 BluRay…-GRP",
        ),
        (
            "Movie 2019 1080p BluRay DTS 6 1 x264-GRP",
            17,
            true,
            "Movie 2019-GRP",
        ),
        (
            "Movie 2019 1080p BluRay DTS-ES 6.1 x264-GRP",
            25,
            false,
            "Movie 2019 BluRay…-GRP",
        ),
        (
            "Movie 2019 1080p BluRay DTS 5 1 2 0 x264-GRP",
            25,
            false,
            "Movie 2019 BluRay…-GRP",
        ),
        (
            "Movie 2019 1080p BluRay DTS 5 1 2 0 x264-GRP",
            18,
            true,
            "Movie 2019-GRP",
        ),
        (
            "Movie 2019 1080p WEB DL AAC2 0 H 264-GRP",
            28,
            false,
            "Movie 2019 WEB DL…H 264-GRP",
        ),
        (
            "Movie 2019 1080p WEB DL AAC2 0 H 264-GRP",
            22,
            false,
            "Movie 2019 WEB DL…-GRP",
        ),
        (
            "Movie 2019 1080p WEB DL AAC2 0 H 264-GRP",
            16,
            true,
            "Movie 2019-GRP",
        ),
        (
            "Blade.Runner.2049.2017.2160p.UHD.BluRay.x265-TERMiNAL",
            30,
            false,
            "Blade.Runner…BluRay-TERMiNAL",
        ),
        (
            "Blade.Runner.2049.2017.2160p.UHD.BluRay.x265-TERMiNAL",
            22,
            false,
            "Blade.Runner…-TERMiNAL",
        ),
        (
            "2001.A.Space.Odyssey.1968.2160p.UHD.BluRay.HDR.HEVC.TrueHD.Atmos.7.1-GRP",
            30,
            false,
            "2001.A.Space.Odyssey.1968…-GRP",
        ),
        (
            "2001.A.Space.Odyssey.1968.2160p.UHD.BluRay.HDR.HEVC.TrueHD.Atmos.7.1-GRP",
            20,
            true,
            "2001.A.Space…-GRP",
        ),
        (
            "Anime.Show.S01E01.1080p.BluRay.Hi10P.FLAC.2.0-GRP",
            30,
            false,
            "Anime…S01E01.BluRay.Hi10P-GRP",
        ),
        (
            "Movie.2019.1080p.BluRay.10bit.x265-GRP",
            22,
            false,
            "Movie…BluRay.10bit-GRP",
        ),
        (
            "Movie 2019 1080p WEB DL DDP5 1 8bit-GRP",
            42,
            true,
            "Movie 2019 8bit-GRP",
        ),
        (
            "Movie 2019 1080p WEB DL DDP5 1 8bit-GRP",
            24,
            false,
            "Movie 2019 WEB DL…-GRP",
        ),
        (
            "Movie.2019.1080p.BluRay.DDP5.1.10bit.x265-GRP",
            30,
            false,
            "Movie.2019.BluRay.10bit-GRP",
        ),
        (
            "Movie.2019.1080p.BluRay.DDP5.1.10bit.x265-GRP",
            22,
            true,
            "Movie.2019.10bit-GRP",
        ),
        (
            "Movie 2019 2160p WEB DL DDP5 1 12bit HEVC-GRP",
            28,
            false,
            "Movie 2019 WEB DL 12bit-GRP",
        ),
        (
            "Movie 2019 2160p WEB DL DDP5 1 12bit HEVC-GRP",
            42,
            true,
            "Movie 2019 12bit-GRP",
        ),
        (
            "Movie.2019.2160p.BluRay.TrueHD.Atmos.7.1.2ch.HEVC-GRP",
            27,
            false,
            "Movie.2019.BluRay…HEVC-GRP",
        ),
        (
            "Movie.2019.2160p.BluRay.TrueHD.Atmos.7.1.2ch.HEVC-GRP",
            42,
            true,
            "Movie.2019-GRP",
        ),
        (
            "Movie 2019 1080p WEB DL AAC 2ch x264-GRP",
            25,
            false,
            "Movie 2019 WEB DL…-GRP",
        ),
        (
            "Movie 2019 1080p WEB DL AAC 2ch x264-GRP",
            42,
            true,
            "Movie 2019-GRP",
        ),
        (
            "Movie.2019.1080p.BluRay.DTS.6ch.x264-GRP",
            25,
            false,
            "Movie.2019.BluRay…-GRP",
        ),
        (
            "Movie.2019.1080p.BluRay.DDP7.1ch.x264-GRP",
            25,
            false,
            "Movie.2019.BluRay…-GRP",
        ),
        (
            "Movie.2019.1080p.BluRay.DDP7.1ch.x264-GRP",
            42,
            true,
            "Movie.2019-GRP",
        ),
        (
            "Movie.2019.1080p.BluRay.5.1ch.x264-GRP",
            42,
            true,
            "Movie.2019-GRP",
        ),
        (
            "Movie.2019.1080p.BluRay.5.1ch.x264-GRP",
            24,
            false,
            "Movie.2019.BluRay…-GRP",
        ),
        (
            "Movie 2019 1080p WEB-DL 2.0ch x264-GRP",
            42,
            true,
            "Movie 2019-GRP",
        ),
        (
            "Movie 2019 1080p WEB-DL 2.0ch x264-GRP",
            30,
            false,
            "Movie 2019 WEB-DL…x264-GRP",
        ),
        (
            "Movie.Name.2024.(Unrated.Extended.Collectors.Edition).BluRay-GRP",
            46,
            false,
            "Movie.Name.2024…Collectors.Edition.BluRay-GRP",
        ),
        (
            "Movie.Name.2024.(Unrated.Extended.Collectors.Edition).BluRay-GRP",
            30,
            true,
            "Movie.Name.2024.Unrated…-GRP",
        ),
        (
            "Movie.Name.2024.(Unrated.Extended.Collectors.Edition).BluRay-GRP",
            54,
            false,
            "Movie.Name.2024.(Unrated.Extended…Edition).BluRay-GRP",
        ),
        (
            "Movie [2024] [Director's Cut] (1080p BluRay x264) [YTS.MX]",
            30,
            false,
            "Movie [2024]…(BluRay) [YTS.MX]",
        ),
        (
            "Movie [2024] [Director's Cut] (1080p BluRay x264) [YTS.MX]",
            20,
            true,
            "Movie…Cut [YTS.MX]",
        ),
        (
            "Show (US) {Part 1} 2024 1080p WEB-DL-GRP",
            18,
            false,
            "Show…WEB-DL-GRP",
        ),
        (
            "And Just Like That… S01E01 Hello It's Me 1080p AMZN WEB-DL DDP5.1 H.264-GRP",
            50,
            false,
            "And Just Like That S01E01 Hello…Me AMZN WEB-DL-GRP",
        ),
        (
            "And Just Like That… S01E01 Hello It's Me 1080p AMZN WEB-DL DDP5.1 H.264-GRP",
            30,
            true,
            "And Just Like…It's Me AMZN-GRP",
        ),
        (
            "And Just Like That… S01E01 Hello It's Me 1080p AMZN WEB-DL DDP5.1 H.264-GRP",
            50,
            true,
            "And Just Like That… S01E01 Hello It's Me AMZN-GRP",
        ),
        (
            "…And Then There Were None 2015 1080p-GRP",
            22,
            false,
            "And Then…None 2015-GRP",
        ),
        (
            "Wait…What 2019 1080p WEB-DL DDP5.1 x264-GRP",
            14,
            false,
            "Wait What…-GRP",
        ),
        ("2160p WEB-DL DV HDR HEVC Atmos", 40, true, "…"),
        (
            "The Return of the King.2003.1080p.BluRay-GRP",
            26,
            false,
            "The…King.2003.BluRay-GRP",
        ),
        (
            "Dune.Part.Two.2024.1080p-ABCDEFGHIJKLMNOPQRSTUVWXYZABCDEFGH",
            30,
            false,
            "Dune.Part.Two.2024…",
        ),
    ] {
        assert_cut(title, width, quality, expected);
    }
    let long = format!(
        "Movie.{}WEB-DL.A-The.rest.of.the.title",
        "Part.".repeat(100)
    );
    let blank = format!("Movie.{}2160p.WEB-DL.DDP5.1.x265-GRP", " ".repeat(600));
    let brackets = format!(
        "Movie.2019.1080p.({}Cut).BluRay-GRP",
        "Extended.".repeat(80)
    );
    for quality in [false, true] {
        assert_cut(&long, 40, quality, "Movie.Part.Part.Part.Part.Part.Part…");
        assert_cut(&blank, 40, quality, "…");
    }
    assert_cut(
        &brackets,
        40,
        false,
        "Movie.2019.Extended.Extended.Extended…",
    );
}

#[test]
fn title_cut_invariants_hold_at_every_width_in_both_quality_modes() {
    use find_torrent::titles::release_token_spans;
    use find_torrent::tui::presentation::TuiWidth;

    fn words(text: &str) -> impl Iterator<Item = &str> {
        text.split(|c: char| c.is_whitespace() || "._…()[]{}-".contains(c))
            .filter(|word| !word.is_empty())
    }
    fn balanced(text: &str) -> bool {
        let mut stack = Vec::new();
        for ch in text.chars() {
            match ch {
                '(' => stack.push(')'),
                '[' => stack.push(']'),
                '{' => stack.push('}'),
                ')' | ']' | '}' if stack.pop() != Some(ch) => return false,
                _ => (),
            }
        }
        stack.is_empty()
    }

    for (title, first, group) in [
        ("Toy.Story.4.2019.1080p.BluRay.x264-GRP", "Toy", "-GRP"),
        (
            "Movie.2019.2160p.BluRay.DTS-X.7.1.4.HEVC-GRP",
            "Movie",
            "-GRP",
        ),
        (
            "Movie.Name.2024.(Unrated.Extended.Collectors.Edition).BluRay-GRP",
            "Movie",
            "-GRP",
        ),
        ("Robot 2.0 (2018) 1080p BluRay-GRP", "Robot", "-GRP"),
        (
            "And Just Like That… S01E01 Hello It's Me 1080p AMZN WEB-DL DDP5.1 H.264-GRP",
            "And",
            "-GRP",
        ),
        ("Movie.2024.1080p.WEB-DL.x264-[DTS]", "Movie", "-[DTS]"),
    ] {
        let tokens: Vec<_> = release_token_spans(title)
            .into_iter()
            .map(|(start, end)| &title[start..end])
            .collect();
        let widest = tokens.iter().map(|token| cell_len(token)).max().unwrap();
        for quality in [None, Some(TuiWidth::QUALITY_CELLS)] {
            for width in 1..=cell_len(title) + 1 {
                let render = || {
                    plain(title_cell(
                        title,
                        "",
                        width,
                        Style::default(),
                        quality,
                        false,
                    ))
                };
                let shown = render();
                let context = (title, width, quality, &shown);
                assert!(
                    !shown.is_empty() && cell_len(&shown) <= width,
                    "{context:?}"
                );
                assert!(balanced(&shown), "{context:?}");
                assert!(shown.matches('…').count() <= 1, "{context:?}");
                assert_eq!(shown, render(), "{context:?}");
                if width > cell_len(first) + cell_len(group) {
                    assert!(shown.ends_with(group), "{context:?}");
                }
                if width > widest {
                    let output: Vec<_> = words(&shown).collect();
                    let mut reachable = vec![false; output.len() + 1];
                    reachable[0] = true;
                    for token in &tokens {
                        let words: Vec<_> = words(token).collect();
                        for start in (0..=output.len()).rev() {
                            if reachable[start] && output[start..].starts_with(&words) {
                                reachable[start + words.len()] = true;
                            }
                        }
                    }
                    assert!(reachable[output.len()], "{context:?}");
                }
            }
        }
    }
}

#[test]
fn removing_quality_keeps_film_decimals_and_release_groups_without_orphans() {
    for (title, expected) in [
        ("2.0 (2018) 1080p BluRay x264 DTS-GRP", "2.0 (2018)-GRP"),
        (
            "Robot 2.0 (2018) 1080p BluRay x264-GRP",
            "Robot 2.0 (2018)-GRP",
        ),
        ("Movie.2024.1080p.WEB-DL.x264-[DTS]", "Movie.2024-[DTS]"),
        (
            "Movie.2024.2160p.WEB-DL.DV.P5.HDR10+.HEVC.Atmos-GRP",
            "Movie.2024.HEVC.Atmos-GRP",
        ),
        (
            "2160p - South Park S29E01 Sickos HDR-GRP",
            "South Park S29E01 Sickos-GRP",
        ),
        (
            "[2160p] - South Park S29E01 Sickos",
            "South Park S29E01 Sickos",
        ),
        (
            "South Park (1997) S13 S13 + Extras (1080p BluRay x265 HEVC AAC 5.1",
            "South Park (1997) S13 S13 + Extras",
        ),
        (
            "South Park - S29E02 - Billionaire Weenietown - 2160p HDR - Ai Upscale -Mesc",
            "South Park - S29E02 - Billionaire Weenietown - Ai Upscale -Mesc",
        ),
        (
            "South Park - S29E02 - Billionaire Weenietown -2160p HDR Ai Upscale -Mesc",
            "South Park - S29E02 - Billionaire Weenietown Ai Upscale -Mesc",
        ),
        (
            "South Park - S29E02 - Weenietown (2160p HDR - Ai Upscale) -Mesc",
            "South Park - S29E02 - Weenietown (Ai Upscale) -Mesc",
        ),
        ("Movie [(2160p)] 2024 x264-GRP", "Movie 2024-GRP"),
    ] {
        assert_cut(title, 100, true, expected);
    }
    let title = "Movie.2024.1080p.WEB-DL.x264-[DTS]";
    let tight = plain(title_cell(title, "", 20, Style::default(), None, false));
    assert!(tight.ends_with("-[DTS]"), "{tight}");
}

fn assert_cut(title: &str, width: usize, quality: bool, expected: &str) {
    use find_torrent::tui::presentation::TuiWidth;
    let shown = plain(title_cell(
        title,
        "",
        width,
        Style::default(),
        quality.then_some(TuiWidth::QUALITY_CELLS),
        false,
    ));
    assert_eq!(shown, expected, "width {width}, quality {quality}, {title}");
}
