//! Release-title fixtures ported from the Python domain suite.
use std::collections::BTreeSet;
use trova::titles::*;

#[test]
fn comparable_packs_are_not_content_evidence() {
    let key = |title: &str| trova::results::ListingFacts::analyze(title).pack;
    let dated = key("Harbor Lights [1997] S03 2160p WEB-DL-A").unwrap();
    assert_eq!(
        dated,
        key("Harbor.Lights.(1997).Season.3.S03.1080p.BluRay-C").unwrap()
    );
    assert_eq!(
        (&*dated.name, dated.year, dated.season),
        ("harbor lights", Some(1997), 3)
    );
    for (tail, season) in [
        ("S03 2160p WEB-DL-A", 3),
        ("S07 2160p WEB-DL-B", 7),
        ("S07 1080p BluRay-F", 7),
        ("S03 720p WEB-DL-G", 3),
    ] {
        let pack = key(&format!("Harbor Lights {tail}")).unwrap();
        assert_eq!(
            (&*pack.name, pack.year, pack.season),
            ("harbor lights", None, season)
        );
    }
    let remake = key("Harbor Lights (2024) S03").unwrap();
    let loose = key("Harbor Lights S03").unwrap();
    let years = SeriesYears::collect([&dated, &dated].into_iter());
    assert_eq!(years.resolve(&dated), years.resolve(&loose));
    let years = SeriesYears::collect([&dated, &remake, &loose].into_iter());
    assert_ne!(years.resolve(&dated), years.resolve(&remake));
    assert!(years.resolve(&loose).is_none());
    for other in ["C", "C++ US", "C++ 1997", "C++ 2"] {
        assert_ne!(key("C++ S03"), key(&format!("{other} S03")));
    }
    assert_eq!(key("C++ S03").unwrap().name, "c++");
    assert!(key("Show S03 + Extras").unwrap().extras);
    assert!(pack_seasons("Show S03 + Extras").is_none());
    assert!(encode_identity("Show S03").is_none());
    for tail in [
        "S00",
        "S01-S03",
        "S03-S03",
        "S03 S04",
        "S03 [S03 Three]",
        "S03E01-E06",
        "S03 Disc 1",
        "S03 Part 1",
        "S03 + Movie",
        "S03 + Extras + Movie",
        "S03 Specials",
        "S03 1080p Unknown",
        "S03+Extras",
        "Complete Series",
        "S03 Complete Series",
        "S03 & S03",
    ] {
        assert_eq!(key(&format!("Show {tail}")), None, "{tail}");
    }
    assert!(key("S03").is_none());
    assert!(key(&format!("Show S03 {}", " ".repeat(TITLE_PARSE_CHARS))).is_none());
}

type LanguageCase<'a> = (&'a str, &'a [&'a str], &'a [&'a str], bool, bool);
type SeasonCase<'a> = (&'a str, &'a [u32], &'a [(u32, u32)]);

#[test]
fn english_preference_uses_audio_metadata() {
    #[rustfmt::skip]
    let cases: &[LanguageCase<'_>] = &[
        ("English.Fixture.2024.1080p.ITA.Audio.ENG.Subs-GRP", &["Italian"], &["English"], false, true),
        ("English.Fixture.2024.1080p.ITA.ENG-GRP", &["English", "Italian"], &[], false, false),
        ("English.Fixture.2024.1080p.WEB-DL-GRP", &[], &[], false, false),
        ("English.Fixture.2024.1080p.FR.DE-GRP", &[], &[], false, false),
        ("English.Fixture.2024.1080p.MULTI-GRP", &[], &[], true, false),
        ("English.Fixture.2024.1080p.DUAL-GRP", &[], &[], true, false),
        ("English.Fixture.2024.1080p.ITA.Subs-GRP", &[], &["Italian"], false, false),
        ("English.Fixture.2024.1080p.x265-ENG", &[], &[], false, false),
    ];
    for &case in cases {
        assert_language(case);
    }
}

#[test]
fn subtitle_tags_never_hide_english_audio() {
    #[rustfmt::skip]
    let cases: &[LanguageCase<'_>] = &[
        ("The.Matrix.1999.VOSTFR.1080p.BluRay.x264-GRP", &[], &["French"], false, false),
        ("The.Matrix.1999.SUBFRENCH.1080p.BluRay.x264-GRP", &[], &["French"], false, false),
        ("The.Matrix.1999.NORDIC.1080p.BluRay.x264-GRP", &[], &[], false, false),
        ("The.Matrix.1999.NORDIC.Subs.1080p.BluRay.x264-GRP", &[], &[], false, false),
        ("The.Matrix.1999.ITA.Subs.1080p.BluRay.x264-GRP", &[], &["Italian"], false, false),
        ("The.Matrix.1999.FRENCH.Sub.1080p.BluRay.x264-GRP", &[], &["French"], false, false),
        ("The.Matrix.1999.SPANISH.Subbed.1080p.BluRay.x264-GRP", &[], &["Spanish"], false, false),
        ("The.Matrix.1999.HINDI.Subtitles.1080p.BluRay.x264-GRP", &[], &["Hindi"], false, false),
        ("The.Matrix.1999.ESP.Subtitulado.1080p.BluRay.x264-GRP", &[], &["Spanish"], false, false),
        ("The.Matrix.1999.ITA.Subtitulados.1080p.BluRay.x264-GRP", &[], &["Italian"], false, false),
        ("The.Matrix.1999.FRENCH.Subtitle.1080p.BluRay.x264-GRP", &[], &["French"], false, false),
        ("The.Last.of.Us.S01E01.1080p.WEB-DL.ENG.SUB.ITA-GRP", &["English"], &["Italian"], false, false),
        ("Show S01E01 [1080p] [ENG SUB ITA]", &["English"], &["Italian"], false, false),
        ("Movie.2020.1080p.BluRay.x264.ENG.Sub.Ita", &["English"], &["Italian"], false, false),
        ("Show.S01E01.1080p.WEB.H264.SUB.ITA-GRP", &[], &["Italian"], false, false),
        ("Movie.2020.1080p.[Sub Ita]", &[], &["Italian"], false, false),
        ("Movie.2020.Subs.ITA.1080p-GRP", &[], &["Italian"], false, false),
        ("Movie.2020.SUBS.FRENCH.1080p-GRP", &[], &["French"], false, false),
        ("Movie.2020.English.Subs.Korean.1080p-GRP", &["English"], &["Korean"], false, false),
        ("Movie.2020.SUB-ITA.1080p-GRP", &[], &["Italian"], false, false),
        ("The.Matrix.1999.1080p.ITA-Subs", &[], &["Italian"], false, false),
        ("The.Matrix.1999.ITA.ENG.Subs.1080p-GRP", &["Italian"], &["English"], false, true),
    ];
    for &case in cases {
        assert_language(case);
    }
}

#[test]
fn english_evidence_survives_explicit_audio_and_language_lists() {
    #[rustfmt::skip]
    let cases: &[LanguageCase<'_>] = &[
        ("Gladiator II   Il Gladiatore II (2024) 720p h264 Ac3 5.1 Ita Eng Sub Eng-MIRCrew", &["English", "Italian"], &["English"], false, false),
        ("Inception 2010 Bluray 2160p AV1 HDR10 EN/FR/DE/ITA/ES AC3 5.1-UH", &["English", "Italian"], &[], false, false),
        ("Inception 2010 PROPER Bluray 2160p AV1 HDR10 EN ITA FR ES DE OPUS 5 1 UH [UserHEVC]", &["English", "Italian"], &[], false, false),
        ("Inception 2010 PROPER Bluray 2160p AV1 HDR10 EN/ITA/FR/ES/DE OPUS 5.1-UH", &["English", "Italian"], &[], false, false),
        ("Movie 2020 ITA-EN", &["English", "Italian"], &[], false, false),
        ("Movie 2020 ENG SUB ITA", &["English"], &["Italian"], false, false),
        ("Movie 2020 FR/DE/ES/IT 1080p-GRP", &[], &[], false, false),
        ("Movie 2020 1080p Sub.Ita-GRP", &[], &["Italian"], false, false),
    ];
    for &case in cases {
        assert_language(case);
    }
}

#[test]
fn subtitle_lists_and_composite_tags_do_not_invent_audio() {
    #[rustfmt::skip]
    let cases: &[LanguageCase<'_>] = &[
        ("Movie (2020) 1080p H264 ITA AC3 5.1 Sub ITA ENG-GRP", &["Italian"], &["English", "Italian"], false, true),
        ("Movie (2020) 1080p iTALiAN.AC3.Sub.ITA.ENG-GRP", &["Italian"], &["English", "Italian"], false, true),
        ("Movie (2020) 1080p ITA AC3 Subs ITA/ENG-GRP", &["Italian"], &["English", "Italian"], false, true),
        ("Movie (2020) 1080p KOREAN Subs ENG ITA-GRP", &["Korean"], &["English", "Italian"], false, true),
        ("Movie (2020) 1080p ITA Audio Subs ITA/FR/ENG/MULTI-GRP", &["Italian"], &["English", "Italian"], false, true),
        ("Movie (2020) 1080p ENG VOSTFR-GRP", &["English"], &["French"], false, false),
        ("Movie (2020) 1080p ITA SUBFRENCH ENG-GRP", &["English", "Italian"], &["French"], false, false),
        ("Movie (2020) 1080p VOSE.Spanish-GRP", &["Spanish"], &["Spanish"], false, true),
    ];
    for &case in cases {
        assert_language(case);
    }
}

#[test]
fn episode_names_are_not_language_evidence() {
    #[rustfmt::skip]
    let cases: &[LanguageCase<'_>] = &[
        ("Friends.S10E13.The.One.Where.Joey.Speaks.French.1080p.WEB-DL.x264-GRP", &[], &[], false, false),
        ("Friends.S10E13.The.One.Where.Joey.Speaks.French.WEB-DL.x264-GRP", &[], &[], false, false),
        ("Friends.S10E13.The.One.Where.Joey.Speaks.French.BluRay.x264-GRP", &[], &[], false, false),
        ("Friends.S10E13.The.One.Where.Joey.Speaks.French.HDTV-GRP", &[], &[], false, false),
        ("Friends.S10E13.The.One.Where.Joey.Speaks.French.x265-GRP", &[], &[], false, false),
        ("Friends.S10E13.The.One.Where.Joey.Speaks.French.-GRP", &[], &[], false, false),
        ("ENG Show.S01E01.Joey.Speaks.French.1080p-GRP", &[], &[], false, false),
        ("Show.S01E01.ENG.Joey.Speaks.French.1080p-GRP", &[], &[], false, false),
        ("Show.S02E03.Italian.1080p", &[], &[], false, false),
        ("Show.S02E03.Italian.1080p.WEB.H264-GRP", &[], &[], false, false),
        ("Show S01E04 French 2160p WEB-DL", &[], &[], false, false),
        ("Show.S01E05.Spanish.Russian.x265-GRP", &[], &[], false, false),
        ("Show.S01E06.Ita.HDTV", &[], &[], false, false),
        ("Show.S01E01.FRENCH.1080p.WEB.H264-GRP", &["French"], &[], false, true),
        ("Show S01E02 ITA 1080p-GRP", &["Italian"], &[], false, true),
        ("Show.S01E01.french.1080p", &["French"], &[], false, true),
        ("Show.S01.French.1080p", &["French"], &[], false, true),
        ("Show.S01E01.German.1080p.WEB.h264-GRP", &["German"], &[], false, true),
        ("Show.S01E01.GERMAN.DL.1080p.WEB.H264-GRP", &["German"], &[], true, false),
        ("Show.S01E01.iTALiAN.WEBRip-GRP", &["Italian"], &[], false, true),
        ("Show.S01.FRENCH.1080p", &["French"], &[], false, true),
        ("Show.2024.S01.FRENCH.1080p", &["French"], &[], false, true),
        ("Show.S01E01.ITA.Subs.1080p-GRP", &[], &["Italian"], false, false),
        ("Show.S01E01.ENG.FRENCH.Subs.1080p-GRP", &["English"], &["French"], false, false),
        ("Friends.S10E13.French.1080p.ITA-GRP", &["Italian"], &[], false, true),
        ("Friends.S10E13.French.ITA-GRP", &[], &[], false, false),
    ];
    for &case in cases {
        assert_language(case);
    }
}

#[test]
fn language_tags_and_foreign_rule_are_conservative() {
    #[rustfmt::skip]
    let truncated = format!("Fixture 2024 {}FRENCHMAN", ".".repeat(512 - "Fixture 2024 ".len() - 6));
    let cases: &[LanguageCase<'_>] = &[
        (
            "Fixture.2024.1080p.[en]-GRP",
            &["English"],
            &[],
            false,
            false,
        ),
        (
            "Fixture.2024.1080p.[eng]-GRP",
            &["English"],
            &[],
            false,
            false,
        ),
        (
            "Fixture.2024.1080p.[english]-GRP",
            &["English"],
            &[],
            false,
            false,
        ),
        (
            "Fixture.2024.1080p.[ita]-GRP",
            &["Italian"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[italian]-GRP",
            &["Italian"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[french]-GRP",
            &["French"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[truefrench]-GRP",
            &["French"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[vff]-GRP",
            &["French"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[vfq]-GRP",
            &["French"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[german]-GRP",
            &["German"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[spanish]-GRP",
            &["Spanish"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[latino]-GRP",
            &["Spanish"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[castellano]-GRP",
            &["Spanish"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[esp]-GRP",
            &["Spanish"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[hindi]-GRP",
            &["Hindi"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[tamil]-GRP",
            &["Tamil"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[telugu]-GRP",
            &["Telugu"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[rus]-GRP",
            &["Russian"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[russian]-GRP",
            &["Russian"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[korean]-GRP",
            &["Korean"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[japanese]-GRP",
            &["Japanese"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[chinese]-GRP",
            &["Chinese"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[polish]-GRP",
            &["Polish"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[portuguese]-GRP",
            &["Portuguese"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[dutch]-GRP",
            &["Dutch"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[turkish]-GRP",
            &["Turkish"],
            &[],
            false,
            true,
        ),
        (
            "Fixture.2024.1080p.[arabic]-GRP",
            &["Arabic"],
            &[],
            false,
            true,
        ),
        ("French Connection 1971 1080p-GRP", &[], &[], false, false),
        ("Hindi Show S01E01 1080p-GRP", &[], &[], false, false),
        ("Fixture.2024.1080p-ESP", &[], &[], false, false),
        ("Fixture.2024.1080p-FRENCH", &[], &[], false, false),
        ("Fixture.2024.1080p-ESP.mkv", &[], &[], false, false),
        ("Fixture.2024.1080p-ESP[TGx]", &[], &[], false, false),
        ("French Connection", &[], &[], false, false),
        ("Fixture.2024.1080p.éFRENCH", &[], &[], false, false),
        (&truncated, &[], &[], false, false),
        (
            "Fixture.2024.1080p.ESPRESSO.ENGAGED.ITALIANA",
            &[],
            &[],
            false,
            false,
        ),
        ("Fixture.2024.PL.GER.FR", &[], &[], false, false),
        ("Fixture 2024 1080p", &[], &[], false, false),
        (
            "Dark S01 GERMAN COMPLETE 720p NF WEBRip x264-GalaxyTV[TGx]",
            &["German"],
            &[],
            false,
            true,
        ),
        (
            "Money Heist S05 COMPLETE SPANISH 1080p",
            &["Spanish"],
            &[],
            false,
            true,
        ),
        (
            "Squid Game S01 COMPLETE KOREAN 720p",
            &["Korean"],
            &[],
            false,
            true,
        ),
        (
            "Show.S01.Season.1.SPANISH.1080p",
            &["Spanish"],
            &[],
            false,
            true,
        ),
        (
            "Movie 2024 WEBRip 1080p x264 EAC3 ITA SUB ITA - Lullozzo",
            &["Italian"],
            &["Italian"],
            false,
            true,
        ),
        (
            "Show.S01.ITA.SUB.ITA.1080p",
            &["Italian"],
            &["Italian"],
            false,
            true,
        ),
        (
            "Show.S02.DDP5.1.FRENCH.1080p",
            &["French"],
            &[],
            false,
            true,
        ),
        (
            "Show.S02E01.AAC2.0.GERMAN.1080p",
            &["German"],
            &[],
            false,
            true,
        ),
        ("Show.S02.5.1.FRENCH.1080p", &["French"], &[], false, true),
        (
            "Show S01 COMPLETE SPANISH 1080p",
            &["Spanish"],
            &[],
            false,
            true,
        ),
        (
            "Show S01 SEASON 1 SPANISH 1080p",
            &["Spanish"],
            &[],
            false,
            true,
        ),
        (
            "Show S01 SERIES SPANISH 1080p",
            &["Spanish"],
            &[],
            false,
            true,
        ),
        (
            "Show S01 PACK SPANISH 1080p",
            &["Spanish"],
            &[],
            false,
            true,
        ),
        (
            "Show S01 REPACK SPANISH 1080p",
            &["Spanish"],
            &[],
            false,
            true,
        ),
        (
            "Show S01 PROPER SPANISH 1080p",
            &["Spanish"],
            &[],
            false,
            true,
        ),
        (
            "Show S01 INTERNAL SPANISH 1080p",
            &["Spanish"],
            &[],
            false,
            true,
        ),
        ("Show S01 01 SPANISH 1080p", &["Spanish"], &[], false, true),
        (
            "Show S01E01 REPACK GERMAN 1080p",
            &["German"],
            &[],
            false,
            true,
        ),
        (
            "Show S01E01 PROPER GERMAN 1080p",
            &["German"],
            &[],
            false,
            true,
        ),
        (
            "Show S01E01 INTERNAL GERMAN 1080p",
            &["German"],
            &[],
            false,
            true,
        ),
        ("Show.S01E05.Complete.French.1080p", &[], &[], false, false),
        ("Show.S01E05.Series.French.1080p", &[], &[], false, false),
        ("Show.S01E05.Pack.French.1080p", &[], &[], false, false),
        ("Show.S01E05.Season.1.French.1080p", &[], &[], false, false),
        (
            "Show.S01E05.Pack.Mentality.French.1080p",
            &[],
            &[],
            false,
            false,
        ),
        ("Show.S01E01.Internal.German", &[], &[], false, false),
        ("Show.S01E01.01.French.1080p", &[], &[], false, false),
        ("Show.S10E01.10.German.1080p", &[], &[], false, false),
        (
            "Friends.S10E13.Joey.Speaks.French.1080p",
            &[],
            &[],
            false,
            false,
        ),
        (
            "Friends.S10E13.The.One.Where.Joey.Speaks.French.1080p",
            &[],
            &[],
            false,
            false,
        ),
        (
            "Friends.S10E13.Complete.Joey.Speaks.French.1080p",
            &[],
            &[],
            false,
            false,
        ),
        ("Show.S01.Season.2.SPANISH.1080p", &[], &[], false, false),
        ("Show.S01.02.SPANISH.1080p", &[], &[], false, false),
        ("Show S01 COMPLETE SPANISH", &[], &[], false, false),
        (
            "Movie 2024 1080p SUB ITA-GRP",
            &[],
            &["Italian"],
            false,
            false,
        ),
        (
            "Movie 2024 1080p ITA.ENG.SUBS-GRP",
            &["Italian"],
            &["English"],
            false,
            true,
        ),
        (
            "Movie 2024 1080p ITA SUB FRENCH-GRP",
            &["Italian"],
            &["French"],
            false,
            true,
        ),
        (
            "Movie 2024 1080p ITA SUB EN-GRP",
            &["Italian"],
            &["English"],
            false,
            true,
        ),
        (
            "Movie 2024 1080p ENG.SUB.ITA-GRP",
            &["English"],
            &["Italian"],
            false,
            false,
        ),
        (
            "Movie 2024 1080p ENG.SUB.ENG-GRP",
            &["English"],
            &["English"],
            false,
            false,
        ),
        (
            "Movie 2024 1080p ITA.SUB.ITA.ENG-GRP",
            &["Italian"],
            &["English", "Italian"],
            false,
            true,
        ),
        (
            "Movie 2024 1080p ITA.VOSTFR.ITA-GRP",
            &["Italian"],
            &["French"],
            false,
            true,
        ),
        (
            "Dune.2021.German.DL.1080p.BluRay.x264-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Show.S01E01.German.DL.1080p.WEB-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Dune.2021.German.DTS.DL.1080p.BluRay.x264-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Show.S01E01.German.DTS.DL.1080p.WEB-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Dune.2021.German.AC3.Dubbed.DL.1080p.BluRay.x264-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Show.S01E01.German.AC3.Dubbed.DL.1080p.WEB-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Dune.2021.German.EAC3D.DL.1080p.BluRay.x264-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Show.S01E01.German.EAC3D.DL.1080p.WEB-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Dune.2021.German.AC3D.DL.1080p.BluRay.x264-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Show.S01E01.German.AC3D.DL.1080p.WEB-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Dune.2021.German.DTSD.DL.1080p.BluRay.x264-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Show.S01E01.German.DTSD.DL.1080p.WEB-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Dune.2021.German.DD51.DL.1080p.BluRay.x264-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Show.S01E01.German.DD51.DL.1080p.WEB-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Dune.2021.German.DDP51.DL.1080p.BluRay.x264-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Show.S01E01.German.DDP51.DL.1080p.WEB-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Dune.2021.German.DDP5.1.DL.1080p.BluRay.x264-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Show.S01E01.German.DDP5.1.DL.1080p.WEB-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Dune.2021.German.AC3MD.DL.1080p.BluRay.x264-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Show.S01E01.German.AC3MD.DL.1080p.WEB-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Dune.2021.German.DD51.Synced.DL.1080p.BluRay.x264-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Show.S01E01.German.DD51.Synced.DL.1080p.WEB-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Dune.2021.German.DTS-HD.DL.1080p.BluRay.x264-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Show.S01E01.German.DTS-HD.DL.1080p.WEB-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Dune.2021.German.5.1.DL.1080p.BluRay.x264-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Show.S01E01.German.5.1.DL.1080p.WEB-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Dune.2021.German.XY3.DL.1080p.BluRay.x264-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Show.S01E01.German.XY3.DL.1080p.WEB-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Dune.2021.German.XY.DL.1080p.BluRay.x264-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Show.S01E01.German.XY.DL.1080p.WEB-GRP",
            &["German"],
            &[],
            true,
            false,
        ),
        (
            "Dune.2021.German.1080p.DL-GRP",
            &["German"],
            &[],
            false,
            true,
        ),
        ("Dune.2021.German.WEB.DL-GRP", &["German"], &[], false, true),
        (
            "Dune.2021.German.BluRay.DL-GRP",
            &["German"],
            &[],
            false,
            true,
        ),
        (
            "Dune.2021.German.x264.DL-GRP",
            &["German"],
            &[],
            false,
            true,
        ),
        (
            "Dune.2021.German.Regraded.DL-GRP",
            &["German"],
            &[],
            false,
            true,
        ),
        ("Dune.2021.1080p.WEB-DL.x264-GRP", &[], &[], false, false),
        (
            "Dune.2021.German.1080p.WEB-DL.x264-GRP",
            &["German"],
            &[],
            false,
            true,
        ),
        (
            "Fixture S01E02 ITA 1080p-GRP",
            &["Italian"],
            &[],
            false,
            true,
        ),
        ("Fixture 1080p ITA-GRP", &["Italian"], &[], false, true),
        (
            "Fixture 2024 ITA 1080p-GRP[ENG]",
            &["English", "Italian"],
            &[],
            false,
            false,
        ),
        (
            "Fixture 2024 iTA ENG 1080p-GRP",
            &["English", "Italian"],
            &[],
            false,
            false,
        ),
        (
            "Fixture 2024 iTA ENGLISH 1080p-GRP",
            &["English", "Italian"],
            &[],
            false,
            false,
        ),
        (
            "Fixture 2024 iTA MULTi 1080p-GRP",
            &["Italian"],
            &[],
            true,
            false,
        ),
        (
            "Fixture 2024 iTA DUAL 1080p-GRP",
            &["Italian"],
            &[],
            true,
            false,
        ),
    ];
    for &case in cases {
        assert_language(case);
    }
}

#[test]
fn unpadded_markers_are_language_anchors() {
    #[rustfmt::skip]
    let cases: &[LanguageCase<'_>] = &[
        ("Show.S01E02.WEB-DL.FRENCH-GRP", &["French"], &[], false, true),
        ("Show.S1E2.WEB-DL.FRENCH-GRP", &["French"], &[], false, true),
        ("Show_S1E2_WEB-DL_FRENCH-GRP", &["French"], &[], false, true),
        ("Show.S1E2.FRENCH.WEB-DL-GRP", &["French"], &[], false, true),
        ("Show.S1E2-E3.WEB-DL.FRENCH-GRP", &["French"], &[], false, true),
        ("Show.S1.WEB-DL.FRENCH-GRP", &["French"], &[], false, true),
        ("Show.S1E2.WEB-DL.FRENCH.ENG-GRP", &["English", "French"], &[], false, false),
        ("Show.S1E2.WEB-DL.MULTI.FRENCH-GRP", &["French"], &[], true, false),
        ("Show.S1E2.WEB-DL.VOSTFR-GRP", &[], &["French"], false, false),
        // Names, groups and marker-like words are still not evidence.
        ("The.French.Show.S1E2.WEB-DL-GRP", &[], &[], false, false),
        ("Show.S1E2.French.Kiss.WEB-DL-GRP", &[], &[], false, false),
        ("Show.S1E2.French.WEB-DL-GRP", &[], &[], false, false),
        ("Show.S1E2.WEB-DL.x264-FRENCH", &[], &[], false, false),
        ("ShowS1E2.WEB-DL.FRENCH-GRP", &[], &[], false, false),
        ("Show.S1E2a.WEB-DL.FRENCH-GRP", &[], &[], false, false),
        ("S1m0ne.WEB-DL.FRENCH-GRP", &[], &[], false, false),
        ("Show.WEB-DL.FRENCH-GRP", &[], &[], false, false),
    ];
    for &case in cases {
        assert_language(case);
    }
}

#[test]
fn trailing_english_tags_are_not_stripped_as_groups() {
    #[rustfmt::skip]
    let cases: &[LanguageCase<'_>] = &[
        ("Movie.2019.720p.WEB-DL.Hindi-English", &["English", "Hindi"], &[], false, false),
        ("Movie (2019) 720p WEB-DL Hindi-English", &["English", "Hindi"], &[], false, false),
        ("Movie.2019.1080p.BluRay.Ita-Eng", &["English", "Italian"], &[], false, false),
        ("Movie.2019.1080p.ITA-ENG.mkv", &["English", "Italian"], &[], false, false),
        ("Movie.2019.1080p.x264-ita-eng", &["English", "Italian"], &[], false, false),
    ];
    for &case in cases {
        assert_language(case);
    }
}

fn assert_language((title, audio, subs, unnamed, foreign): LanguageCase<'_>) {
    let evidence = language_evidence(title);
    assert_eq!(evidence.audio, audio.iter().copied().collect(), "{title}");
    assert_eq!(release_languages(title), evidence.audio, "{title}");
    assert_eq!(
        evidence.subtitles,
        subs.iter().copied().collect(),
        "{title}"
    );
    assert_eq!(evidence.unnamed_audio, unnamed, "{title}");
    assert_eq!(
        evidence.english_audio(),
        audio.contains(&"English"),
        "{title}"
    );
    assert_eq!(evidence.foreign_audio(), foreign, "{title}");
}

#[test]
fn archive_token_matches_whole_final_tokens_only() {
    #[rustfmt::skip]
    let cases: &[(&str, Option<&str>)] = &[
        ("VisionQuest S01E05 Firewall 1080p WEB iso", Some("iso")),
        ("VisionQuest S01E05 Firewall 720p 7z", Some("7z")),
        ("Movie.2012.1080p.BluRay.RAR", Some("rar")),
        ("Movie 2012 [zip]", Some("zip")),
        ("Movie-2012-exe ", Some("exe")),
        ("Unzipped.2012.1080p.BluRay-GRP", None),
        ("Show.S01E01.ZIPPER", None),
        ("Movie.2012.iso.1080p.BluRay-GRP", None),
        ("Movie_2012_iso", None),
        ("VisionQuest S01E05 Firewall CAKES", None),
        ("", None),
    ];
    for &case in cases {
        let (title, expected) = case;
        assert_eq!(archive_token(title), expected, "{title}");
    }
}

#[test]
fn release_kind_and_marker() {
    #[rustfmt::skip]
    let cases: &[(&str, Kind, &str)] = &[
        ("Show S01", Kind::Pack, "S01"),
        ("Show Season 1", Kind::Pack, "S01"),
        ("Show S01-S03", Kind::Pack, "S01–03"),
        ("Show S01 S03", Kind::Pack, "S01+03"),
        ("Show Seasons 1 to 3", Kind::Pack, "S01–03"),
        ("Show S01.COMPLETE", Kind::Pack, "S01"),
        ("Show Complete Series", Kind::Pack, "Series"),
        ("Show Series COMPLETE", Kind::Pack, "Series"),
        ("Show Complete Season", Kind::Pack, "Pack"),
        ("Show S01E05", Kind::Episode, "S01E05"),
        ("Show S01E01-E02", Kind::Unknown, "S01E01–02"),
        ("The.Last.of.Us.S02E01-07", Kind::Unknown, "S02E01–07"),
        ("Breaking.Bad.S05E01-16", Kind::Unknown, "S05E01–16"),
        ("Lupin S04E01-26", Kind::Unknown, "S04E01–26"),
        ("Show S2E1-7 of 7", Kind::Unknown, "S02E01–07"),
        ("Show S01E01-S01E10 1080p", Kind::Unknown, ""),
        ("Show S01E01 to S01E10", Kind::Unknown, ""),
        ("Show.S01E01.S01E02", Kind::Unknown, ""),
        ("Show S01E05+E06", Kind::Unknown, ""),
        ("Show Season 2 Episode 5", Kind::Unknown, ""),
        ("Show S02 EP05", Kind::Unknown, ""),
        ("Show S02 Ep.05", Kind::Unknown, ""),
        ("Show Season 2 - Ep 5", Kind::Unknown, ""),
        ("[SubsPlease] Show S2 - 05 (1080p)", Kind::Unknown, ""),
        ("[SubsPlease] Show S2 - 05v2 (1080p)", Kind::Unknown, ""),
        ("Show S01 EP05v2", Kind::Unknown, ""),
        ("Show S01 Episode 5v2", Kind::Unknown, ""),
        ("Show S2 - 2160p", Kind::Pack, "S02"),
        ("Show S02 - 1080p", Kind::Pack, "S02"),
        ("Show S01 Episodes 1-10", Kind::Unknown, ""),
        ("Show Season 1 Episode 1-10", Kind::Unknown, ""),
        ("Show S05 Vol 2 EP (06-10) 720p", Kind::Unknown, ""),
        ("Show S01 EPs (01-10)", Kind::Unknown, ""),
        ("Show.S01.Episode.05.1080p.WEB", Kind::Unknown, ""),
        ("Show.S01.Episodes.1-10.COMPLETE.1080p", Kind::Unknown, ""),
        ("Show.Season.1.Episode.5.1080p", Kind::Unknown, ""),
        ("Show_S01_Episode_05_1080p", Kind::Unknown, ""),
        ("Show S01 Episode-05", Kind::Unknown, ""),
        ("Show S01 Ep-05", Kind::Unknown, ""),
        ("Show S01 Ep_05", Kind::Unknown, ""),
        ("[Group] Show Season 2 - 05 (1080p)", Kind::Unknown, ""),
        ("Season 2 - 05v2", Kind::Unknown, ""),
        ("[Group] Show 2nd Season - 05", Kind::Unknown, ""),
        ("Show.S01.-.05", Kind::Unknown, ""),
        ("Show S2 – 05", Kind::Unknown, ""),
        ("Show S02 — 05", Kind::Unknown, ""),
        ("Show Season 2 — 05", Kind::Unknown, ""),
        ("Show (S02) - 05", Kind::Unknown, ""),
        ("Show S2 05 (1080p)", Kind::Unknown, ""),
        ("Show S02.05.1080p", Kind::Unknown, ""),
        ("Show 2nd Season 05", Kind::Unknown, ""),
        ("Show S02 1", Kind::Unknown, ""),
        ("Show S02 123", Kind::Unknown, ""),
        ("Show S02 1234", Kind::Unknown, ""),
        ("One Piece S01 - 1071 [1080p]", Kind::Unknown, ""),
        ("Show S01 - 1234", Kind::Unknown, ""),
        ("(S02) - 1100", Kind::Unknown, ""),
        ("Show S02 02", Kind::Unknown, ""),
        ("Show S01 - 01 S01", Kind::Unknown, ""),
        ("Show (S01) - 01 S01", Kind::Unknown, ""),
        ("Show Season 2 - 02 S02", Kind::Unknown, ""),
        ("Show S02 - 02 [S02 1080p]", Kind::Unknown, ""),
        ("Show S02 - 01 [S01+S02]", Kind::Unknown, ""),
        ("Show S02 02 S02", Kind::Unknown, ""),
        ("Show (S02) - 05 S05", Kind::Unknown, ""),
        ("Show S02 – 05 S05", Kind::Unknown, ""),
        ("Show S02 — 05 S05", Kind::Unknown, ""),
        ("Show.S01.05.S05", Kind::Pack, "S01+05"),
        ("Show S01 5.1ch", Kind::Pack, "S01"),
        ("Show S01 2.0ch", Kind::Pack, "S01"),
        ("Breaking Bad (2008) Season 1 5 S01 S05 (1080p BluRay x265 HEVC 10bit AAC 5.1 Silence) [QxR]", Kind::Pack, "S01+05"),
        ("La casa de papel A K A Money Heist SEASON 1 2 3 4 S01 S02 S03 S04 DUAL AUDIO SPA ENG 720p 10bit WEBRip 2CH x265 HEVC-PSA", Kind::Pack, "S01–04"),
        ("Show S02 1080p", Kind::Pack, "S02"),
        ("Show S02 2024", Kind::Pack, "S02"),
        ("Show S02 1999", Kind::Pack, "S02"),
        ("Show S02 10bit", Kind::Pack, "S02"),
        ("Show S02 5.1", Kind::Pack, "S02"),
        ("Show S02 2.0", Kind::Pack, "S02"),
        ("Show S02 7.1", Kind::Pack, "S02"),
        ("Show S02 COMPLETE", Kind::Pack, "S02"),
        ("Show S01 - 2024", Kind::Pack, "S01"),
        ("Show S01 - 1999", Kind::Pack, "S01"),
        ("Show S01 - 5.1", Kind::Pack, "S01"),
        ("Show S01 - 2.0 audio", Kind::Pack, "S01"),
        ("Show S01 — 7.1", Kind::Pack, "S01"),
        ("Show S01 - 1080", Kind::Unknown, ""),
        ("Show S01 - 720", Kind::Unknown, ""),
        ("Show S01 - 2160", Kind::Unknown, ""),
        ("One Piece S01 - 1080 (1080p)", Kind::Unknown, ""),
        ("One Piece S01 - 1080 [1080p]", Kind::Unknown, ""),
        ("Detective Conan S01 - 720 [720p]", Kind::Unknown, ""),
        ("Show S02 1080", Kind::Pack, "S02"),
        ("Show S01 – 1080", Kind::Unknown, ""),
        ("Show S01 — 720", Kind::Unknown, ""),
        ("Show.S01.-.2160", Kind::Unknown, ""),
        ("Show S01 - 10bit", Kind::Pack, "S01"),
        ("Show S02 Season 3", Kind::Pack, "S02–03"),
        ("Show S01 EP-GRP", Kind::Pack, "S01"),
        ("Show S01 -EPiC", Kind::Pack, "S01"),
        ("Show S01 x264-EP1C", Kind::Pack, "S01"),
        ("Show S01 H264-EPSiLON", Kind::Pack, "S01"),
        ("Show S01 (EP)", Kind::Pack, "S01"),
        ("Show S01 Epilogue", Kind::Pack, "S01"),
        ("Show S01 Epic", Kind::Pack, "S01"),
        ("Show S01 x265-v2", Kind::Pack, "S01"),
        ("Show S01 1080p-v2", Kind::Pack, "S01"),
        ("Show S02 - Complete", Kind::Pack, "S02"),
        ("Show Season 1-3", Kind::Pack, "S01–03"),
        ("Show Seasons 1 - 3", Kind::Pack, "S01–03"),
        ("Show S01 - S03", Kind::Pack, "S01–03"),
        ("Show Season 1 - 3", Kind::Unknown, ""),
        ("Movie 2024 1080p 10bit", Kind::Unknown, ""),
        ("Show Special COMPLETE", Kind::Unknown, ""),
        ("Show 1x07", Kind::Unknown, ""),
        ("Show S02 E04 1080p", Kind::Unknown, ""),
        ("Show S02 E01 E26/155 1080p", Kind::Unknown, ""),
        ("Show_S02_05_1080p", Kind::Unknown, ""),
        ("Show_S02_-_05_1080p", Kind::Unknown, ""),
        ("Show_Season_2_05_1080p", Kind::Unknown, ""),
        ("Show_2nd_Season_05_1080p", Kind::Unknown, ""),
        ("Show_S01_05_S05", Kind::Pack, "S01+05"),
        ("Show_S02_1080p", Kind::Pack, "S02"),
        ("Show_S02_1080", Kind::Pack, "S02"),
        ("Show_S02_2024_1080p", Kind::Pack, "S02"),
        ("Show_S02_10bit", Kind::Pack, "S02"),
        ("Show_S02_5.1_1080p", Kind::Pack, "S02"),
        ("Show Season 11 - 5.1", Kind::Pack, "S11"),
        ("Show Seasons 1-3 - 5.1", Kind::Pack, "S01–03"),
        ("Show.Seasons.1-13.5.1", Kind::Pack, "S01–13"),
        ("Show.S02.5.1ch.1080p", Kind::Pack, "S02"),
        ("Show.S02.5.1.1080p", Kind::Pack, "S02"),
        ("Show.S02.5.6CH.1080p", Kind::Unknown, ""),
        ("Show.S02.5.5.1.1080p", Kind::Unknown, ""),
        ("Show.S02.5.1.0.1080p", Kind::Unknown, ""),
    ];
    for &case in cases {
        let (title, kind, marker) = case;
        assert_eq!(release_kind(title), kind, "{title}");
        assert_eq!(kind_marker(title, false), marker, "{title}");
        assert_eq!(
            keeps_kind(title, KindFilter::Packs),
            kind != Kind::Episode,
            "{title}"
        );
        assert_eq!(
            keeps_kind(title, KindFilter::Episodes),
            kind != Kind::Pack,
            "{title}"
        );
        assert!(keeps_kind(title, KindFilter::All), "{title}");
    }
}

#[test]
fn query_kind_normalizes_separators_in_episode_clues() {
    #[rustfmt::skip]
    let cases: &[(&str, KindFilter)] = &[
        ("Show.S01.Episode.05", KindFilter::All),
        ("Show.S01.Episodes.1-10", KindFilter::All),
        ("Show.Season.1.Episode.5", KindFilter::All),
        ("Show_S01_Episode_05", KindFilter::All),
        ("Show_S02_05", KindFilter::All),
        ("Show_S02_1080p", KindFilter::Packs),
        ("Show S01 Episode-05", KindFilter::All),
        ("Show S01 Ep-05", KindFilter::All),
        ("Show S01 Ep_05", KindFilter::All),
        ("Show S01 EP-GRP", KindFilter::Packs),
        ("Show S01 x264-EP1C", KindFilter::Packs),
        ("Show S01", KindFilter::Packs),
    ];
    for &case in cases {
        let (query, expected) = case;
        assert_eq!(query_kind(query), expected, "{query}");
    }
}

#[test]
fn season_markers_read_every_spelling_indexers_use() {
    #[rustfmt::skip]
    let cases: &[SeasonCase<'_>] = &[
        ("Show S11E03 1080p", &[11], &[]),
        ("Show S11 1080p WEB-DL-GRP", &[11], &[]),
        ("Show Season 11 1080p", &[11], &[]),
        ("Show.Season.3.1080p", &[3], &[]),
        ("Show S01-S13 Complete Series", &[1, 13], &[(1, 13)]),
        ("Show Seasons 1-3 720p", &[1, 3], &[(1, 3)]),
        ("Show Season 1 to 13 1080p", &[1, 13], &[(1, 13)]),
        ("Show.S01-S13_Complete", &[1, 13], &[(1, 13)]),
        ("American Horror Story Season 11, 2024", &[11], &[]),
        ("Show Season 11, 1080p WEB-DL", &[11], &[]),
        ("Show Seasons 1 to 3 and 5", &[1, 3, 5], &[(1, 3)]),
        ("Show.S01-S13.4K.WEB-DL", &[1, 13], &[(1, 13)]),
        ("Show.S01-S13.8bit", &[1, 13], &[(1, 13)]),
        ("Show.Seasons.1-13.4K", &[1, 13], &[(1, 13)]),
        ("Show.S01-S13.5.1", &[1, 13], &[(1, 13)]),
        ("Show Season 11 - 5.1CH", &[11], &[]),
        ("Show Season 11, 7.1CH", &[11], &[]),
        ("Show Season 11 - 5.1 CH", &[11], &[]),
        ("Show Season 11 - 5.1", &[11], &[]),
        ("Show Season 11 - 5.1.1080p.WEB-DL", &[11], &[]),
        ("Show Season 11 - 5.1.2160p", &[11], &[]),
        ("Show Season 11 - 5.1.10bit", &[11], &[]),
        ("Show Season 11 - 5.1.H.264", &[11], &[]),
        ("Show Season 11 - 5.1.2.Atmos", &[11], &[]),
        ("Show Season 11, 2.0.x265", &[11], &[]),
        ("Show.Seasons.1-13.5.1", &[1, 13], &[(1, 13)]),
        ("Show.Seasons.1-13.5.1CH", &[1, 13], &[(1, 13)]),
        ("Show.Seasons.1-13.5.1.1080p.WEB-DL", &[1, 13], &[(1, 13)]),
        ("Show_Seasons_1-13.5.1_1080p", &[1, 13], &[(1, 13)]),
        ("Show.Seasons.1-13.6CH.1080p", &[1, 13], &[(1, 13)]),
        ("Show.S01-04.5.1.1080p", &[1, 4], &[(1, 4)]),
        ("Show.S01-4.7.1.1080p", &[1, 4], &[(1, 4)]),
        ("Show.Seasons.1-5.5.1", &[1, 5], &[(1, 5)]),
        ("Show.Seasons.1-5.2.0.1080p", &[1, 5], &[(1, 5)]),
        ("Show.Seasons.1-5.1.0.1080p", &[1, 5], &[(1, 5)]),
        ("Show.Seasons.1-5.6CH", &[1, 5], &[(1, 5)]),
        ("Show.Seasons.1.to.3.5.1", &[1, 3], &[(1, 3)]),
        ("Show Seasons 1, 2.5.1", &[1, 2], &[]),
        ("Show.S01-S13.1080p.WEB-DL", &[1, 13], &[(1, 13)]),
        ("Show.S01-S13.2160p", &[1, 13], &[(1, 13)]),
        ("Show.Seasons.1-13.1080p", &[1, 13], &[(1, 13)]),
        ("Show S01, S02.720p", &[1, 2], &[]),
        ("Show.S02E04.1080p.WEB-DL", &[2], &[]),
        ("Show Season 11 5.1", &[11], &[]),
        ("Show Season 11 10 bit", &[11], &[]),
        ("Show Season 11, 5.1ch", &[11], &[]),
        ("Show S11 DDP5.1", &[11], &[]),
        ("Show Season 11, 4K", &[11], &[]),
        ("Show Season 11 - 10bit", &[11], &[]),
        ("S1m0ne 1080p", &[], &[]),
        ("Seasons 1, 2, and 3", &[1, 2, 3], &[]),
        ("Show.Seasons.1.to.13", &[1, 13], &[(1, 13)]),
        ("Season 1 to Season 13", &[1, 13], &[(1, 13)]),
        ("American Horror Story S13E03 1080P PROPER AMZN WEB DL DDP5 1 X265 POOTLED", &[13], &[]),
        ("Seasons 1, 2-5", &[1, 2, 5], &[(2, 5)]),
        ("Show Seasons 1 and 2 1080p", &[1, 2], &[]),
        ("Show S01, S02, S03", &[1, 2, 3], &[]),
        ("Show S11 E01 1080p", &[11], &[]),
        ("Show S01 through S13", &[1, 13], &[(1, 13)]),
        ("Show S01 thru S13", &[1, 13], &[(1, 13)]),
        ("Show Complete Series 1080p", &[], &[]),
        ("Show S01E01-02 1080p", &[1], &[]),
        ("Show S01E01.S01E02", &[1], &[]),
    ];
    for &(title, seasons, ranges) in cases {
        assert_eq!(
            season_markers(title),
            (seasons.iter().copied().collect(), ranges.to_vec()),
            "{title}"
        );
    }
    assert!(keeps_season("Show.S01-S13_Complete", 11));
    assert!(keeps_season("Show Seasons 1 to 3 and 5", 5));
    assert!(keeps_season("Show.S01-S13.4K.WEB-DL", 11));
    assert!(keeps_season("Show.S01-S13.5.1", 11));
    assert!(keeps_season("Show.Seasons.1-13.5.1", 7));
    assert!(keeps_season("Show.S01-S13.1080p.WEB-DL", 11));
    assert!(!keeps_season("Show Season 11 - 5.1", 7));
    assert!(keeps_season("Seasons 1, 2, and 3", 3));
    assert!(keeps_season("Show.Seasons.1.to.13", 11));
    assert!(keeps_season("Season 1 to Season 13", 11));
    assert!(keeps_season(
        "American Horror Story S13E03 1080P PROPER AMZN WEB DL DDP5 1 X265 POOTLED",
        13
    ));
    assert!(!keeps_season(
        "American Horror Story S13E03 1080P PROPER AMZN WEB DL DDP5 1 X265 POOTLED",
        11
    ));
    assert!(keeps_season("Seasons 1, 2-5", 5));
    assert!(keeps_season("Show Seasons 1 and 2 1080p", 2));
    assert!(keeps_season("Show.S11.E01.1080p", 11));
    assert!(keeps_season("Show Season 1 to 13 1080p", 11));
}

#[test]
fn query_season_needs_one_unambiguous_season() {
    #[rustfmt::skip]
    let cases: &[(&str, Option<u32>)] = &[
        ("Show.Seasons.1-13.4K", None),
        ("Show.Seasons.1-13.1080p", None),
        ("Show Season 11 - 5.1", Some(11)),
        ("Show Season 11, 4K", Some(11)),
        ("American Horror Story S11", Some(11)),
        ("S11", Some(11)),
        ("show S11E05", Some(11)),
        ("American Horror Story", None),
        ("American Horror Story 2011", None),
        ("show S11 S12", None),
        ("show seasons 1-3", None),
        ("show seasons 1 to 3", None),
        ("show season 1 through 13", None),
        ("show S01 thru S13", None),
        ("Show.S01-S13_Complete", None),
        ("Show Seasons 1 and 2", None),
        ("Show S11 E01", Some(11)),
        ("Show S11 E01 S12", None),
        ("American Horror Story Season 11, 2024", Some(11)),
        ("Show.Seasons.1.to.13", None),
        ("Seasons 1, 2, and 3", None),
    ];
    for &case in cases {
        let (query, expected) = case;
        assert_eq!(query_season(query), expected, "{query}");
    }
}

#[test]
fn pack_identity_rejects_partial_packs_and_bundles() {
    #[rustfmt::skip]
    let cases: &[(&str, &[&str], &[u32])] = &[
        ("VisionQuest S01-S02 1080p", &["visionquest"], &[1, 2]),
        ("VisionQuest S01 1080p", &["visionquest"], &[1]),
        ("VisionQuest S03 1080p", &["visionquest"], &[3]),
        ("VisionQuest Complete Series 1080p", &[], &[]),
        ("VisionQuest S01 Episodes 1-2", &[], &[]),
        ("Other VisionQuest S01 1080p", &["other", "visionquest"], &[1]),
        ("VisionQuest S01 Part 1 1080p", &[], &[]),
        ("VisionQuest S01 Vol.2 1080p", &[], &[]),
        ("VisionQuest S01 + Specials", &[], &[]),
        ("VisionQuest S01.Extras", &[], &[]),
        ("VisionQuest S01.Bonus.Features", &[], &[]),
        ("VisionQuest S01.Featurettes", &[], &[]),
        ("VisionQuest Origins S01", &["visionquest", "origins"], &[1]),
        ("VisionQuest : Season 04", &["visionquest"], &[4]),
        ("VisionQuest Season.2.Pt.1", &[], &[]),
        ("VisionQuest S02.Cour.1", &[], &[]),
        ("VisionQuest S02.Disc.1", &[], &[]),
        ("VisionQuest S02.Disk1", &[], &[]),
        ("VisionQuest S02 [01-05]", &[], &[]),
        ("VisionQuest S02.Batch.1-6", &[], &[]),
        ("VisionQuest S02.First.Half", &[], &[]),
        ("VisionQuest S02 01-05", &[], &[]),
        ("Breaking.Bad.S01-S05.+.El.Camino.1080p.BluRay.x264", &[], &[]),
        ("Breaking Bad S01 + Better Call Saul S01", &[], &[]),
        ("Breaking Bad S01-S05 + Movie 1080p", &[], &[]),
        ("Breaking Bad S01 + Webisodes", &[], &[]),
        ("Breaking Bad S01 + Unaired Pilot", &[], &[]),
        ("Breaking Bad S01 + Commentary", &[], &[]),
        ("Breaking Bad S01 + Shorts", &[], &[]),
        ("Breaking Bad S01 + Gag Reel", &[], &[]),
        ("Breaking Bad S01 Minisodes", &[], &[]),
        ("Breaking Bad S01 & Halt and Catch Fire S01", &[], &[]),
        ("Breaking Bad S01 and El Camino", &[], &[]),
        ("Twin Peaks S01-S02 + Fire Walk With Me", &[], &[]),
        ("Breaking Bad S01 Commentary", &[], &[]),
        ("Breaking Bad S01 Film", &[], &[]),
        ("Breaking Bad S01 Movie", &[], &[]),
        ("Breaking Bad S01 Webisodes", &[], &[]),
        ("Breaking Bad S01 Pilot", &[], &[]),
        ("Breaking Bad S01 Shorts", &[], &[]),
        ("Breaking Bad S01 Gag Reel", &[], &[]),
        ("Breaking Bad S01 Better Call Saul S01", &[], &[]),
        ("Mr.Robot.S01-4.S01-04.COMPLETE.10bit", &["mr", "robot"], &[1, 2, 3, 4]),
        ("Mr. Robot : Season 04 S04 [2019] COMPLETE HD MA Kira [SEV]", &["mr", "robot"], &[4]),
        ("Mr Robot S01 [i_c]", &["mr", "robot"], &[1]),
        ("Mr.Robot.S03.COMPLETE.10bit.2CH-PSA", &["mr", "robot"], &[3]),
        ("Breaking Bad S01-S05 Plus El Camino", &[], &[]),
        ("Mr Robot S01 Including El Camino", &[], &[]),
        ("Mr Robot S01 incl El Camino", &[], &[]),
        ("Mr Robot S01 with El Camino", &[], &[]),
        ("Mr Robot S01 OST", &[], &[]),
        ("Mr Robot S01 Soundtrack", &[], &[]),
        ("Mr.Robot.S01.2160p.WEB-DL.DDP5.1.HDR10+.H.265", &["mr", "robot"], &[1]),
        ("Mr.Robot.S01.2160p.WEB-DL.DD+ 5.1.H.265", &["mr", "robot"], &[1]),
        ("Mr.Robot.S01.2160p.WEB-DL.DDP5.1.H.265", &["mr", "robot"], &[1]),
        ("Mr.Robot.S01.2160p.WEB-DL.DDP+ 5.1.H.265", &["mr", "robot"], &[1]),
        ("Mr Robot Seasons 1 & 2", &["mr", "robot"], &[1, 2]),
        ("Mr Robot Season 1 & 2 Complete", &["mr", "robot"], &[1, 2]),
        ("Mr Robot S01 & S02", &["mr", "robot"], &[1, 2]),
        ("Mr Robot Seasons 1 and 2", &["mr", "robot"], &[1, 2]),
        ("Mr Robot S01 and S02", &["mr", "robot"], &[1, 2]),
        ("Mr Robot S01 PT-BR 1080p", &["mr", "robot"], &[1]),
        ("Mr Robot S01 pt1 1080p", &[], &[]),
        ("Mr Robot Season 11 - 5.1", &["mr", "robot"], &[11]),
        ("Mr Robot Season 11 - 5.1CH", &["mr", "robot"], &[11]),
        ("Mr Robot Season 11 - 5.1 CH", &["mr", "robot"], &[11]),
        ("Mr Robot Season 11, 7.1CH", &["mr", "robot"], &[11]),
        ("Mr_Robot_Season_11_-_5.1", &["mr", "robot"], &[11]),
        ("Mr Robot Season 11 S11 - 5.1", &["mr", "robot"], &[11]),
        ("Mr Robot S11 -- Season 11 - 5.1", &["mr", "robot"], &[11]),
        ("Mr Robot Seasons 1-3 - 5.1", &["mr", "robot"], &[1, 2, 3]),
        ("Mr Robot S01-S03 -- Seasons 1-3 - 5.1", &["mr", "robot"], &[1, 2, 3]),
        ("Mr Robot S01-S13.5.1", &["mr", "robot"], &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13]),
        ("Mr.Robot.Seasons.1-13.5.1.1080p", &["mr", "robot"], &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13]),
        ("Mr.Robot.Seasons.1-3.5.1.1080p", &["mr", "robot"], &[1, 2, 3]),
        ("Mr.Robot.Seasons.1-3.6CH.1080p", &["mr", "robot"], &[1, 2, 3]),
        ("Mr Robot Season 11 - 5.1.1080p", &["mr", "robot"], &[11]),
        ("Mr.Robot.S02.5.6CH.1080p", &[], &[]),
        ("Mr Robot Season 11 - 5.1 Better Call Saul S05", &[], &[]),
        ("Mr_Robot_S02_05_1080p", &[], &[]),
        ("Mr_Robot_S02_1080p", &["mr", "robot"], &[2]),
    ];
    for &(title, words, seasons) in cases {
        let expected = (!words.is_empty()).then(|| {
            (
                words.iter().map(|s| (*s).to_owned()).collect(),
                seasons.iter().copied().collect(),
            )
        });
        assert_eq!(pack_seasons(title), expected, "{title}");
    }
}

#[test]
fn corpus_quality_aliases() {
    #[rustfmt::skip]
    let cases: &[(&str, &str, &str)] = &[
        ("Amelie et la metaphysique des tubes 2025 1080p BluRay DD 5 1 x264 playHD", "audio", "DD"),
        ("John.Wick.Chapter.2.2017..Blu-Ray.1080p.HDR.HEVC.DD.5.1-DDR", "audio", "DD"),
        ("Godzilla Minus One (2023) Eng 1080p  BRRip x265 DD 5.1 Esub", "audio", "DD"),
        ("Shogun.S01E01-10.WEB-DL.1080p.E AC3+AC3.ITA.ENG.SUBS.HEVC", "audio", "DD+"),
        ("Godzilla Minus One 2023 Japanese 1080p Colorized Blu Ray REMUX DD 5.1 TrueHD 7 1 Atmos AVC-TheBiscuitMan", "audio", "Atmos"),
        ("One Piece S01E01 08 WEB DL 1080p E AC3 AC3 ATMOS ITA ENG SUBS HEVC", "audio", "Atmos"),
        ("Dune.Part.Two.2024.2160p.WEB-DL.DV.HDR10.PLUS.ENG.LATINO.H265.MKV-BEN.THE.MEN", "hdr", "HDR10+"),
        ("Oppenheimer 2023 2160p REMUX IMAX Dolby Vision And HDR10 PLUS ENG ITA LATINO DTS-HD Master DDP5 1 DV x265 MKV-BEN THE MEN", "hdr", "HDR10+"),
        ("Godzilla Minus One (2023) 2160p H265 HDR10 D V iTA EnG Jap EAC3 Multisub AsPiDe MIRCrew", "dv", "DV"),
        ("Godzilla Minus One (2023) 2160p H265 HDR10 D.V iTA EnG Jap EAC3 Multisub-MIRCrew", "dv", "DV"),
        ("John Wick Chapter 3 Parabellum 2019.UHD.2160p.HDR.WEB.Rip.DDP...", "source", "WEBRip"),
        ("Oppenheimer 2023 2160p IMAX UHDRemux HYBRID HDR DV TheEqualizer", "source", "REMUX"),
        ("Dune  Part Two (2024) (2160p x265 10bit HDR UHD BD Atmos) [Prof]", "source", "BluRay"),
        ("One Piece S17E674 683 1999 2014 Mkv BDMux 1080p Ita Jap Ac3 Subs ProgettoOnePiece", "source", "BluRay"),
        ("[DBD-Raws][4K_HDR][哥斯拉-1.0/Godzilla Minus One/ゴジラ-1.0][正式版][2160P][UHDBDRip][HEVC-10bit][简繁英双语外挂][FLAC][MKV]", "source", "BluRay"),
        ("Better.Call.Saul.S06E11.Breaking.Bad.2160p.WEBMux.ITA.ENG.DD5.1.x265 BlackBit.mkv", "source", "WEB"),
        ("Cubicles 2024 S03 1080p SonyLIV WEB DL MULTi AAC2 0 H 264", "source", "WEB"),
        ("-    The Batman S01E05 The Man Who Would Be Bat 1080p FLAC 2 0 AVC REMUX-FraMeSToR", "audio", "FLAC"),
        ("[DBD-Raws][4K_HDR][哥斯拉-1.0/Godzilla Minus One/ゴジラ-1.0][正式版][2160P][UHDBDRip][HEVC-10bit][简繁英双语外挂][FLAC][MKV]", "audio", "FLAC"),
        ("Amelie.2001.aka.Le.fabuleux.destin.dAmelie.Poulain.1080p.BluRay.10bit.HEVC.Opus.5.1.RFranklin", "audio", "Opus"),
        ("John Wick.2014.2160p.HDR10.BRRip.OPUS7.1.AV1.BluBit", "audio", "Opus"),
        ("The Dark Knight.2008.2160p.HDR10.BRRip.OPUS5.1.AV1.BluBit", "audio", "Opus"),
        ("Movie.2019.1080p.BluRay.FLAC2.0", "audio", "FLAC"),
        ("Oppenheimer (2023) IMAX 2160p UHD HDR BluRay VVenC H 266 VVC AAC 5 1 [RAV1NE]", "codec", "VVC"),
        ("Oppenheimer (2023) IMAX 2160p UHD HDR BluRay VVenC H.266 VVC AAC 5.1 [RAV1NE]", "codec", "VVC"),
    ];
    for &case in cases {
        let (title, role, label) = case;
        assert_eq!(quality_labels(title).get(role), Some(&label), "{title}");
        assert!(
            quality_tokens(title)
                .iter()
                .any(|tag| (tag.role, tag.label) == (role, label)),
            "{title}"
        );
    }
}

#[test]
fn corpus_four_digit_episodes_have_no_partial_identity() {
    #[rustfmt::skip]
    let cases: &[(&str,)] = &[
        ("One Piece S01E1179 One Do-or-Die Second-Gaban vs the Knights of God 1080p BILI WEB-DL AAC2 0 H 264-VARYG mkv", ),
        ("One Piece S01E1180 Elbaph in Despair-Diabolical Covenant Domi Reversi 1080p BILI WEB-DL AAC2.0 H.264-VARYG (Multi-Subs)", ),
        ("One Piece S31E1156 The Long-sought Elbaph The Big Reunion Banquet 1080p CR WEB-DL DUAL AAC2.0 H.264-VARYG (Dual-Audio, Multi-Subs)", ),
    ];
    for &case in cases {
        let (title,) = case;
        assert_eq!(release_kind(title), Kind::Unknown, "{title}");
        assert_eq!(kind_marker(title, false), "", "{title}");
        assert_eq!(kind_marker(title, true), "", "{title}");
        assert_eq!(release_episodes(title), None, "{title}");
    }
}

#[test]
fn corpus_uploader_component_is_not_flac_audio() {
    #[rustfmt::skip]
    let cases: &[(&str,)] = &[
        ("[Anime-FLAC] Princess Principal - Crown Handler Movies (Chapter 1-4) (BD 1080p) (Batch) (Ongoing)", ),
    ];
    for &case in cases {
        let (title,) = case;
        assert!(!quality_labels(title).contains_key("audio"), "{title}");
        assert!(
            quality_tokens(title).iter().all(|tag| tag.role != "audio"),
            "{title}"
        );
    }
}

#[test]
fn separated_dd_requires_a_complete_channel_layout() {
    #[rustfmt::skip]
    let cases: &[(&str,)] = &[
        ("Movie DD 2019 1080p WEB", ),
        ("Movie 2019 1080p WEB DD 5", ),
        ("Paw.DD.25th.Anniversary.2019.1080p.WEB", ),
    ];
    for &case in cases {
        let (title,) = case;
        assert!(!quality_labels(title).contains_key("audio"), "{title}");
        assert!(
            quality_tokens(title).iter().all(|tag| tag.role != "audio"),
            "{title}"
        );
    }
}

#[test]
fn dotted_initials_are_not_dolby_vision() {
    #[rustfmt::skip]
    let cases: &[(&str,)] = &[
        ("Movie 2019 1080p BluRay D.V.D", ),
        ("Movie.2019.1080p.R.D.V.Doc", ),
    ];
    for &case in cases {
        let (title,) = case;
        assert!(!quality_labels(title).contains_key("dv"), "{title}");
        assert!(
            quality_tokens(title).iter().all(|tag| tag.role != "dv"),
            "{title}"
        );
    }
}

#[test]
fn quality_decision_tokens_used_by_tui() {
    #[rustfmt::skip]
    let cases: &[(&str, &str)] = &[
        ("Dune.Part.Two.2024.2160p.UHD.BluRay.REMUX.DV.HDR.HEVC.TrueHD.Atmos-FGT", "2160p REMUX DV HDR HEVC Atmos"),
        ("Dune Part Two (2024) [1080p] [WEBRip] [5.1] [YTS.MX]", "1080p WEBRip 5.1"),
        ("Dune: Part Two 2024 1080p AMZN WEB-DL DDP5 1 Atmos H 264-FLUX", "1080p WEB-DL H.264 Atmos"),
        ("Dune.Part.Two.2024.1080p.HDTS.x264-SUNSCREEN", "1080p CAM/TS H.264"),
        ("Show.S01E01.HDR10+.2160p.WEB.h265", "2160p WEB HDR10+ HEVC"),
        ("The.Office.US.S02E01.DVDRip.XviD-TOPAZ", "DVD XviD"),
        ("Dave.S01E01.720p.HDTV.x264", "720p HDTV H.264"),
        ("Movie.4K.1080p.WEB-DL", "1080p WEB-DL"),
        ("Movie.2019.1080p.UHD.BluRay.x264", "1080p BluRay H.264"),
        ("Movie.4K.WEB-DL", "2160p WEB-DL"),
        ("Ubuntu 24.04 LTS Desktop amd64", ""),
        ("Film_2026_2160p_WEB-DL_DV_HDR_HEVC", "2160p WEB-DL DV HDR HEVC"),
        ("Film.2026.1080p.CAM.x264", "1080p CAM/TS H.264"),
        ("Film.2026.TS.x264", "CAM/TS H.264"),
        ("Cam.2018.1080p.WEB-DL", "1080p WEB-DL"),
        ("Webcam.Stories.2020.720p", "720p"),
        ("Film.2026.1080p.DVDScr.x264", "1080p CAM/TS H.264"),
        ("Film.2026.1080p.SCR.x264", "1080p CAM/TS H.264"),
        ("Film.2026.TC.x264", "CAM/TS H.264"),
        ("Film.2026.1080p.R5.x264", "1080p CAM/TS H.264"),
        ("Film.2026.1080p.TELECiNE.x264", "1080p CAM/TS H.264"),
        ("Film.1080i.TC.WEBRip.x264", "1080p CAM/TS H.264"),
        ("Film.UHD.R5.DVDRip.x264", "2160p CAM/TS H.264"),
        ("Film.4K.SCR.x264", "2160p CAM/TS H.264"),
        ("Film.1080i.CAM.x264", "1080p CAM/TS H.264"),
        ("Film.UHD.TELECiNE.x264", "2160p CAM/TS H.264"),
        ("Film.TC.1080i.x264", "1080p H.264"),
        ("Film.UHD.BluRay.x264-TC.mkv", "2160p BluRay H.264"),
        ("Show.S01E05.1080i.HDTV.MPEG2.TS", "1080p HDTV"),
        ("Show.S01E05.1080i.HDTV.DD5.1.MPEG2-TS", "1080p HDTV DD"),
        ("Show.S01E05.1080i.HDTV.H.264-GRP.TS", "1080p HDTV H.264"),
        ("Show.S01E05.1080i.HDTV.H.264-GRP.TS [eztv]", "1080p HDTV H.264"),
        ("Show.S01E05.1080i.HDTV.MPEG2.TS.x264", "1080p HDTV H.264"),
        ("Film.2023.HQ.TS-GRP", "CAM/TS"),
        ("Film.2023.1080p.HQ.TS-GRP", "1080p CAM/TS"),
        ("Film.2023.HQ.TS", ""),
        ("Film.2026.TS", "CAM/TS"),
        ("Film.2026.1080p.TS", "1080p CAM/TS"),
        ("Film.1080i.TS.x264", "1080p CAM/TS H.264"),
        ("Film.TS.1080i.x264", "1080p H.264"),
        ("Film.2020.1080p.BluRay.x264-TC", "1080p BluRay H.264"),
        ("Film.2020.1080p.BluRay.x264-TC.mkv", "1080p BluRay H.264"),
        ("Film.2020.1080p.BluRay.x264-TC[TGx]", "1080p BluRay H.264"),
        ("Film 2020 1080p BluRay x264-TC [rarbg]", "1080p BluRay H.264"),
        ("Film.2020.1080p.BluRay.x264-TC-RARBG", "1080p BluRay H.264"),
        ("Film.2020.1080p.BluRay.x264-TC-Obfuscated", "1080p BluRay H.264"),
        ("Film.2020.1080p.WEB-DL.x264-TC_eztv", "1080p WEB-DL H.264"),
        ("Film.2020.1080p.BluRay.x264-TC (1)", "1080p BluRay H.264"),
        ("Film.2020.1080p.BluRay.x264-TC.fix.mkv", "1080p BluRay H.264"),
        ("Film.2020.1080p.BluRay.x264-TC.HDR", "1080p CAM/TS HDR H.264"),
        ("Film.2020.1080p.BluRay.x264-TC.DTS", "1080p CAM/TS H.264 DTS"),
        ("Film.2020.1080p.BluRay.x264-TC.DV", "1080p CAM/TS DV H.264"),
        ("Film.2020.1080p.BluRay.x264-TC.DDP5.1", "1080p CAM/TS H.264 DD+"),
        ("Film.2020.1080p.BluRay.x264-TC.AAC2.0", "1080p CAM/TS H.264 AAC"),
        ("Film.2020.1080p.BluRay.x264-TC.DTSHD", "1080p CAM/TS H.264 DTS"),
        ("Film.2020.1080p.BluRay.x264-TC.HDR10plus", "1080p CAM/TS HDR10+ H.264"),
        ("Film.2020.1080p.BluRay.x264-TC[HDR]", "1080p CAM/TS HDR H.264"),
        ("Film.2020.1080p.BluRay.x264-TC[DDP5.1]", "1080p CAM/TS H.264 DD+"),
        ("Film.2020.1080p.BluRay.x264-TC(AAC2.0)", "1080p CAM/TS H.264 AAC"),
        ("Film.2020.1080p.BluRay.x264-TC[HDR x264]", "1080p CAM/TS HDR H.264"),
        ("Film.2020.1080p.BluRay.x264-TC(DTS-HD MA)", "1080p CAM/TS H.264 DTS"),
        ("Film.2020.1080p.BluRay.x264-TC[YTS]", "1080p BluRay H.264"),
        ("Film.2020.1080p.BluRay.x264-TC(credits)", "1080p BluRay H.264"),
        ("Film.2020.1080p.BluRay.x264-TC[notHDR]", "1080p BluRay H.264"),
        ("Film.2020.1080p.BluRay.x264-TS", "1080p BluRay H.264"),
        ("Film.2020.1080p.BluRay.x264-TS.mkv", "1080p BluRay H.264"),
        ("Film.2020.1080p.BluRay.x264-TS.HDR", "1080p CAM/TS HDR H.264"),
        ("Film.2020.1080p.BluRay.x264.TS.HDR", "1080p CAM/TS HDR H.264"),
        ("Film.2026.1080p.BluRay.x264.TS[HDR x264]", "1080p CAM/TS HDR H.264"),
        ("Film.2026.1080p.BluRay.x264.TS(DTS-HD MA)", "1080p CAM/TS H.264 DTS"),
        ("Film.2020.1080p.BluRay.x264-TS.DDP5.1", "1080p CAM/TS H.264 DD+"),
        ("Film.2021.1080p.WEB-DL.DDP.5.1.H.264-R5", "1080p WEB-DL H.264 DD+"),
        ("Film.2023.DVDRip-R5.XviD", "CAM/TS XviD"),
        ("Film.2023.DVDRip-R5-XviD", "CAM/TS XviD"),
        ("Film.2009.R5.DVDRip.XviD-GRP", "CAM/TS XviD"),
        ("Film.2023.SCR.DVDRip.XviD", "CAM/TS XviD"),
        ("Film.2021.TC.WEBRip.x264", "CAM/TS H.264"),
        ("Movie.2024.HDTC.x264", "CAM/TS H.264"),
        ("Film 2021 1080p BluRay SCR fix", "1080p CAM/TS"),
        ("Film 2020 1080p BluRay x264 TC", "1080p CAM/TS H.264"),
        ("Film (2020) 1080p BluRay x264 [TC]", "1080p CAM/TS H.264"),
        ("Film.2026.1080p.tc.x264", "1080p H.264"),
        ("Film.2026.1080p.screenshot.x264", "1080p H.264"),
        ("Film.2026.1080p.iTA.WEB-DL.x264", "1080p WEB-DL H.264"),
        ("Film.2026.2160p.DV.P5.HDR.HEVC", "2160p DV P5 HDR HEVC"),
        ("Film.2026.2160p.DoVi.Profile.5.HEVC", "2160p DV P5 HEVC"),
        ("Film.2024.Telesync.720p", "720p CAM/TS"),
    ];
    for &case in cases {
        let (title, expected) = case;
        let labels = quality_labels(title);
        let actual = QUALITY_ROLES
            .iter()
            .filter_map(|role| labels.get(role).copied())
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(actual, expected, "{title}");
    }
}

#[test]
fn encode_identity_requires_exact_unambiguous_media() {
    #[rustfmt::skip]
    let cases: &[(&str, &str, bool)] = &[
        ("Show.S01E02.1080p", "show S1E002 720p", true),
        ("Show.S01E01-E03.1080p", "Show.S01E01E02E03.720p", true),
        ("Show.S01E01-E03.1080p", "Show.S01E01E03.720p", false),
        ("Show.S01E01-E03.1080p", "Show.S01E01.720p", false),
        ("Show.S01E01.1080p", "Show.S02E01.720p", false),
        ("Show.S01E01.1080p", "Show.S01E01.720p.Part2", false),
        ("Show.S01E01.1080p", "Show.S01E01.720p.S02", false),
        ("Show.S01E01.1080p", "Other.Show.S01E01.720p", false),
        ("Show.2024.S01E01.1080p", "Show.2021.S01E01.720p", false),
        ("Show.S01.1080p", "Show.S01.720p", false),
        ("Film.Part.Two.2024.1080p", "film part two (2024) 720p", true),
        ("1917.2019.1080p", "1917 (2019) 720p", true),
        ("Movie.2024.1080p", "Movie.2013.720p", false),
        ("Movie.2024.1080p", "Movie.720p", false),
        ("Movie.2024.1080p", "Movie.2024.720p.Directors.Cut", false),
        ("Movie.2024.1080p", "Movie.2024.720p.And.Other.Movie.1080p", false),
        ("News.2024.09.10.1080p", "News.2024.09.10.720p", false),
        ("Show.2024.1x02.1080p", "Show.2024.1x02.720p", false),
        ("C++.2024.1080p", "C.2024.720p", false),
    ];
    for &case in cases {
        let (left, right, expected) = case;
        let a = encode_identity(left);
        let b = encode_identity(right);
        assert_eq!(a.is_some() && a == b, expected, "{left} vs {right}");
    }
}

#[test]
fn quality_ranking_detects_ai_upscales_only_after_an_anchor() {
    #[rustfmt::skip]
    let cases: &[(&str, bool)] = &[
        ("South Park - S29E02 - Billionaire Weenietown - 2160p HDR - Ai Upscale -Mesc", true),
        ("Show.S01E01.2160p.WEB-DL.DV.HDR.HEVC.Atmos.AI.Upscale-GRP", true),
        ("Show.S01E01.2160p.WEB-DL.DV.HDR.HEVC.Atmos.AI-Upscaled-GRP", true),
        ("Show 2012 2160p WEB-DL DV HDR HEVC Atmos Upscaled-GRP", true),
        ("Show.2012.2160p.WEB-DL.DV.HDR.HEVC.Atmos.UPSCALE-GRP", true),
        ("Show.S01E01.2160p.WEBRip.x264-REAL", false),
        ("Upscale.Living.2012.2160p.WEB-DL.HDR-GRP", false),
        ("The Upscaled Man 2012 2160p WEB-DL HDR-GRP", false),
        ("Show.2012.2160p.WEB-DL.HDR.x265-UPSCALERS", false),
        ("Show.S01E01.1080p.BluRay.REMUX.DV.HDR.HEVC.Atmos-LOW", false),
    ];
    for &case in cases {
        let (title, expected) = case;
        assert_eq!(upscaled(title), expected, "{title}");
    }
}

#[test]
fn cached_quality_parses_cannot_be_poisoned_by_callers() {
    let title = "Cache Safety 2026 1080p BluRay x265";
    let (mut labels, mut tokens) = (quality_labels(title), quality_tokens(title));
    let expected = (labels.clone(), tokens.clone());
    labels.clear();
    tokens.clear();
    assert_eq!((quality_labels(title), quality_tokens(title)), expected);
}

#[test]
fn corpus_multi_episode_run_remains_unknown() {
    let title = "Dark.Matter.S02E01-02.2160p.ATVP.WEB-DL.ITA.ENG.DDP5.1.Atmos.DV.HDR.H.265-G66";
    assert_eq!(release_kind(title), Kind::Unknown);
    assert_eq!(kind_marker(title, false), "S02E01–02");
    assert_eq!(kind_marker(title, true), "S02E01–E02");
}

#[test]
fn new_quality_labels_keep_default_unranked_score() {
    for (role, label, fallback, ranks) in [
        ("audio", "FLAC", 0, &*AUDIO_RANK),
        ("audio", "Opus", 0, &*AUDIO_RANK),
        ("codec", "VVC", 1, &*CODEC_RANK),
    ] {
        let title = format!("Unranked.2023.1080p.BluRay.{label}");
        assert_eq!(quality_labels(&title)[role], label);
        assert!(!ranks.contains_key(label));
        assert_eq!(ranks.get(label).copied().unwrap_or(fallback), fallback);
    }
}

#[test]
fn alias_boundaries_and_unambiguous_h266_spellings() {
    for spelling in ["DD 5.1", "DD.5.1", "DD 5 1", "DD 2 0", "DD5.1"] {
        let title = format!("Movie.2019.1080p.WEB.{spelling}");
        assert_eq!(quality_labels(&title)["audio"], "DD");
        assert!(
            quality_tokens(&title)
                .iter()
                .any(|token| &title[token.start..token.end] == spelling)
        );
    }
    for word in ["FLACophone", "OPUScript", "FLAC2019", "OPUS25th"] {
        assert!(!quality_labels(&format!("Movie.2019.1080p.{word}")).contains_key("audio"));
    }
    for spelling in ["H266", "H.266", "H 266"] {
        assert_eq!(
            quality_labels(&format!("Movie.2023.1080p.{spelling}"))["codec"],
            "VVC"
        );
    }
    for title in ["DVD", "D.Venture", "AD.V", "D.VD"] {
        assert!(!quality_labels(title).contains_key("dv"));
    }
    assert_eq!(quality_labels("WEB.Ripper")["source"], "WEB");
    assert!(!quality_labels("BDMovie").contains_key("source"));
    assert!(!quality_labels("H.2660").contains_key("codec"));
    assert_eq!(quality_labels("Movie.2023.2160p.D.V.P5.HDR")["dv"], "DV P5");
}

#[test]
fn dotted_web_dl_still_reads_web() {
    assert_eq!(
        quality_labels("Cubicles 2024 S03 1080p SonyLIV WEB.DL MULTi AAC2 0 H 264")["source"],
        "WEB"
    );
}

#[test]
fn prefix_parsers_ignore_the_large_raw_suffix() {
    let ordinary = "Fictional.Cache.Probe.S03E02.1080p.WEB-DL.x265.ITA.DDP5.1-GRP";
    let prefix = format!("{ordinary:.<TITLE_PARSE_CHARS$}");
    let raw = format!("{prefix}2160p.ENG.S01E11.{}", "x".repeat(65_536));
    assert_eq!(parsed_title(&raw), prefix);
    assert_eq!(title_tokens(&raw), title_tokens(&prefix));
    assert_eq!(release_episodes(&raw), release_episodes(&prefix));
    assert_eq!(release_kind(&raw), release_kind(&prefix));
    assert_eq!(release_languages(&raw), release_languages(&prefix));
    assert_eq!(quality_labels(&raw), quality_labels(&prefix));
    assert_eq!(quality_tokens(&raw), quality_tokens(&prefix));
}

#[test]
fn language_parser_distinguishes_complete_from_truncated_final_word() {
    let width = TITLE_PARSE_CHARS - "ITA".len();
    let prefix = format!("{:.<width$}ITA", "Fictional.2024.1080p.");
    assert_eq!(release_languages(&prefix), BTreeSet::from(["Italian"]));
    assert!(release_languages(&format!("{prefix}LIAN")).is_empty());
    assert!(release_languages(&format!("{prefix}.ENG")).is_empty());
    assert_eq!(release_languages(&prefix), BTreeSet::from(["Italian"]));
}

#[test]
fn archive_suspicion_uses_full_title_tail_not_parsed_prefix() {
    let width = TITLE_PARSE_CHARS - "iso".len();
    let prefix = format!("{:.<width$}iso", "Fictional.2024.1080p.");
    assert_eq!(archive_token(&format!("{prefix}.mkv")), None);
    assert_eq!(archive_token(&format!("{prefix}.mkv.[RAR]")), Some("rar"));
}

#[test]
fn a_bare_trailing_episode_marker_makes_a_release_unparseable() {
    for title in [
        "VisionQuest S01E05+E04 1080p",
        "VisionQuest S01E05 & E04 1080p",
        "VisionQuest S01E05 & E04v2 1080p",
        "VisionQuest S01E05+E04v2 1080p",
        "VisionQuest S01E05+E04x265-GRP",
        "VisionQuest S01E05 & E04A 1080p",
        "VisionQuest S01E05 & E04.1080p",
    ] {
        assert_eq!(release_episodes(title), None, "{title}");
    }
    for title in [
        "VisionQuest S01E05 1080p",
        "VisionQuest S01E05v2 1080p",
        "VisionQuest S01E05x265-GRP",
    ] {
        assert_eq!(
            release_episodes(title),
            Some((vec!["visionquest".to_owned()], 1, vec![5])),
            "{title}"
        );
    }
}

#[test]
fn release_spans_and_indexed_file_episodes_have_distinct_contracts() {
    for (run, release, indexed) in [
        ("S01E01-E05", &[1, 2, 3, 4, 5][..], &[1, 2, 3, 4, 5][..]),
        ("S01E01-05", &[1, 2, 3, 4, 5], &[1, 2, 3, 4, 5]),
        ("S01E05-E01", &[1, 2, 3, 4, 5], &[5]),
        ("S01E01E03E05", &[1, 2, 3, 4, 5], &[1, 3, 5]),
        ("S01E01-E14", &[], &[1]),
        ("S01E1179", &[], &[]),
        ("S01E01A", &[], &[]),
        ("S01E01-02x265", &[], &[]),
    ] {
        let title = format!("Show {run}.1080p");
        assert!(has_episode_marker(&title));
        assert_eq!(
            release_episodes(&title),
            (!release.is_empty()).then(|| (vec!["show".to_owned()], 1, release.to_vec())),
            "{title}"
        );
        assert_eq!(
            indexed_episodes(&title),
            indexed
                .iter()
                .map(|&episode| (1, episode))
                .collect::<Vec<_>>(),
            "{title}"
        );
    }
    let target = EpisodeTarget {
        series: vec!["show".to_owned()],
        season: 1,
        episode: 3,
    };
    assert!(target.matches("Show.S01E02-E04.1080p"));
    assert!(!target.matches("Show.S01E02E04.1080p"));
    assert!(!target.matches("Other.Show.S01E03.1080p"));
    assert!(!target.matches("Show.S02E03.1080p"));
    assert!(!target.matches("Show.S01E03+E04.1080p"));
}

#[test]
fn show_names_and_leading_kind_tokens_use_the_shared_markers() {
    for query in [
        "VisionQuest S01E05",
        "VisionQuest S01",
        "VisionQuest season 1",
    ] {
        assert_eq!(query_show(query).as_deref(), Some("VisionQuest"));
    }
    assert_eq!(
        query_show(".Étrange_Show._Season_4").as_deref(),
        Some("Étrange Show")
    );
    assert_eq!(query_show("VisionQuest"), None);
    assert_eq!(query_show("— S01E05"), None);
    for (title, expected) in [
        ("S01E05 1080p", Some("S01E05")),
        ("S01E01-E07 1080p", Some("S01E01-E07")),
        ("S02 1080p", Some("S02")),
        ("S01E05v2 1080p", Some("S01E05v2")),
        ("S01E05x265 1080p", None),
        ("S01-S03 1080p", Some("S01-S03")),
        ("S01 - S03 1080p", Some("S01 - S03")),
        ("Seasons 1 - 3 1080p", Some("Seasons 1 - 3")),
        ("Season 11 - 5.1 1080p", Some("Season 11")),
        ("Seasons 1-13.5.1 1080p", Some("Seasons 1-13")),
        ("Show S01E05 1080p", None),
    ] {
        assert_eq!(leading_kind_token(title), expected, "{title}");
    }
}

#[test]
fn unicode_casefold_composition_numbers_and_byte_spans() {
    assert_eq!(casefold("ẞ İ Σ ς"), "ss i\u{307} σ σ");
    assert_eq!(
        title_tokens("Ａme\u{301}lie Straße ２０１９"),
        ["ａmélie", "strasse", "２０１９"]
    );
    assert_eq!(
        release_episodes("Amélie.S٠١E٠٢.1080p"),
        Some((vec!["amélie".to_owned()], 1, vec![2]))
    );
    let title = "東京…Amélie_2019_WEB-DL_DDP5.1_H.264";
    let spans = release_token_spans(title);
    assert_eq!(
        spans.iter().map(|&(s, e)| &title[s..e]).collect::<Vec<_>>(),
        ["東京", "Amélie", "2019", "WEB-DL", "DDP5.1", "H.264"]
    );
    assert_eq!(
        quality_tokens(title)
            .iter()
            .filter(|tag| tag.label == "DD+")
            .map(|tag| &title[tag.start..tag.end])
            .collect::<Vec<_>>(),
        ["DDP5.1"]
    );
    let long = format!("{} 2160p", "é".repeat(TITLE_PARSE_CHARS));
    assert_eq!(parsed_title(&long).chars().count(), TITLE_PARSE_CHARS);
    assert!(quality_labels(&long).is_empty());
    assert_eq!(encode_identity(&long), None);
}

#[test]
fn unicode_regex_delimiters_agree_with_word_and_space_rules() {
    let title = "Amélie\u{200d}S03\u{1c}1080p\u{301}WEB-DL\u{1c}DoVİ";
    assert_eq!(query_season(title), Some(3));
    assert_eq!(query_show(title).as_deref(), Some("Amélie\u{200d}"));
    assert_eq!(
        quality_labels(title),
        QualityLabels::from([("resolution", "1080p"), ("source", "WEB-DL"), ("dv", "DV"),])
    );
    assert_eq!(indexed_episodes("Show S01E01\u{1c}E02"), [(1, 1), (1, 2)]);
    assert_eq!(quality_labels("Film 2024 TELECİNE")["source"], "CAM/TS");
    assert!(pack_seasons("Show S01 Specıals").is_none());
}

#[test]
fn regex_word_classes_do_not_fold_combining_marks_into_letters() {
    // U+0345 is a combining mark even though it case-folds to an iota.
    let season = "Show S02\u{345} 1080p";
    assert_eq!(query_season(season), Some(2));
    assert_eq!(kind_marker(season, false), "S02");
    assert_eq!(release_kind("Show complete series\u{345}"), Kind::Pack);

    let movie = "Movie 2019 1080p\u{345}";
    assert_eq!(quality_labels(movie)["resolution"], "1080p");
    assert_eq!(
        encode_identity(movie),
        Some(("movie".to_owned(), 2019, vec![]))
    );
    assert_eq!(
        quality_labels("Movie 2019 1080p DD 5.1\u{345}")["audio"],
        "DD"
    );
    assert_eq!(quality_labels("Movie 2019 1080p DV \u{345} P5")["dv"], "DV");
    assert_eq!(
        release_languages("Show S02\u{345} FRENCH 1080p"),
        BTreeSet::from(["French"])
    );
    assert_eq!(encode_identity("Show S01E01 1080p Part1\u{345}"), None);
}

#[test]
fn logical_release_tokens_keep_channels_and_numbers_whole() {
    for (title, expected) in [
        (
            "Robot 2 0 2018 WEB DL",
            &["Robot", "2 0", "2018", "WEB DL"][..],
        ),
        ("Part 2 5.1 1080p", &["Part", "2 5.1", "1080p"]),
        (
            "Film 2019 1080p Part 2 5.1",
            &["Film", "2019", "1080p", "Part", "2", "5.1"],
        ),
        (
            "Film.2019.1080p.DTS-HD.MA.5.1ch.10bit",
            &["Film", "2019", "1080p", "DTS-HD.MA.5.1ch", "10bit"],
        ),
        (
            "Film.2019.1080p.Atmos.7.1.2ch",
            &["Film", "2019", "1080p", "Atmos.7.1.2ch"],
        ),
        (
            "Film.2019.1080p.TC(AAC2.0)",
            &["Film", "2019", "1080p", "TC", "(AAC2.0)"],
        ),
    ] {
        assert_eq!(
            release_token_spans(title)
                .into_iter()
                .map(|(s, e)| &title[s..e])
                .collect::<Vec<_>>(),
            expected,
            "{title}"
        );
    }
}

#[test]
fn quality_ranking_inputs_distinguish_hdr_and_movie_size() {
    for (title, rank) in [
        ("Ranked.2012.2160p.REMUX.DV.P5.HDR.HEVC", 0),
        ("Ranked.2012.2160p.REMUX.DV.HDR.HEVC", 4),
        ("Ranked.2012.2160p.REMUX.HDR.HEVC", 3),
        ("Ranked.2012.2160p.REMUX.DV.HEVC", 2),
        ("Ranked.2012.2160p.REMUX.HEVC", 1),
    ] {
        assert_eq!(hdr_rank(&quality_labels(title)), rank, "{title}");
    }
    let gib = 1 << 30;
    for (title, size, expected) in [
        ("Ranked.2012.1080p.REMUX.x264", Some(2 * gib - 1), true),
        ("Ranked.2012.1080p.REMUX.x264", Some(2 * gib), false),
        ("Ranked.S01E01.1080p.WEB-DL.x264", Some(gib), false),
        (
            "Ranked.2012.2160p.REMUX.DV.HDR.HEVC",
            Some(8 * gib - 1),
            true,
        ),
        ("Ranked.2012.2160p.REMUX.DV.HDR.HEVC", Some(8 * gib), false),
        ("Ranked.2012.720p.BluRay.XviD", Some(gib), false),
        ("Ranked.2012.BluRay.XviD", Some(gib), false),
        ("Ranked.2012.2160p.REMUX.DV.HDR.HEVC", None, false),
    ] {
        assert_eq!(
            implausible_movie_size(title, size.map(trova::models::Magnitude::from).as_ref()),
            expected,
            "{title}"
        );
    }
}
