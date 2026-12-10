//! Exact decision-token labels from the reference TUI suite.
use super::plain;
use find_torrent::tui::presentation::release_quality;
use ratatui::style::Color;

#[test]
fn quality_reads_contextual_decision_tokens() {
    for (title, expected) in [
        (
            "Dune.Part.Two.2024.2160p.UHD.BluRay.REMUX.DV.HDR.HEVC.TrueHD.Atmos-FGT",
            "2160p REMUX DV HDR HEVC Atmos",
        ),
        (
            "Dune Part Two (2024) [1080p] [WEBRip] [5.1] [YTS.MX]",
            "1080p WEBRip 5.1",
        ),
        (
            "Dune: Part Two 2024 1080p AMZN WEB-DL DDP5 1 Atmos H 264-FLUX",
            "1080p WEB-DL H.264 Atmos",
        ),
        (
            "Dune.Part.Two.2024.1080p.HDTS.x264-SUNSCREEN",
            "1080p CAM/TS H.264",
        ),
        ("Show.S01E01.HDR10+.2160p.WEB.h265", "2160p WEB HDR10+ HEVC"),
        ("The.Office.US.S02E01.DVDRip.XviD-TOPAZ", "DVD XviD"),
        ("Dave.S01E01.720p.HDTV.x264", "720p HDTV H.264"),
        ("Movie.4K.1080p.WEB-DL", "1080p WEB-DL"),
        ("Movie.2019.1080p.UHD.BluRay.x264", "1080p BluRay H.264"),
        ("Movie.4K.WEB-DL", "2160p WEB-DL"),
        ("Ubuntu 24.04 LTS Desktop amd64", ""),
        (
            "Film_2026_2160p_WEB-DL_DV_HDR_HEVC",
            "2160p WEB-DL DV HDR HEVC",
        ),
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
        (
            "Show.S01E05.1080i.HDTV.H.264-GRP.TS [eztv]",
            "1080p HDTV H.264",
        ),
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
        (
            "Film 2020 1080p BluRay x264-TC [rarbg]",
            "1080p BluRay H.264",
        ),
        ("Film.2020.1080p.BluRay.x264-TC-RARBG", "1080p BluRay H.264"),
        (
            "Film.2020.1080p.BluRay.x264-TC-Obfuscated",
            "1080p BluRay H.264",
        ),
        ("Film.2020.1080p.WEB-DL.x264-TC_eztv", "1080p WEB-DL H.264"),
        ("Film.2020.1080p.BluRay.x264-TC (1)", "1080p BluRay H.264"),
        (
            "Film.2020.1080p.BluRay.x264-TC.fix.mkv",
            "1080p BluRay H.264",
        ),
        (
            "Film.2020.1080p.BluRay.x264-TC.HDR",
            "1080p CAM/TS HDR H.264",
        ),
        (
            "Film.2020.1080p.BluRay.x264-TC.DTS",
            "1080p CAM/TS H.264 DTS",
        ),
        ("Film.2020.1080p.BluRay.x264-TC.DV", "1080p CAM/TS DV H.264"),
        (
            "Film.2020.1080p.BluRay.x264-TC.DDP5.1",
            "1080p CAM/TS H.264 DD+",
        ),
        (
            "Film.2020.1080p.BluRay.x264-TC.AAC2.0",
            "1080p CAM/TS H.264 AAC",
        ),
        (
            "Film.2020.1080p.BluRay.x264-TC.DTSHD",
            "1080p CAM/TS H.264 DTS",
        ),
        (
            "Film.2020.1080p.BluRay.x264-TC.HDR10plus",
            "1080p CAM/TS HDR10+ H.264",
        ),
        (
            "Film.2020.1080p.BluRay.x264-TC[HDR]",
            "1080p CAM/TS HDR H.264",
        ),
        (
            "Film.2020.1080p.BluRay.x264-TC[DDP5.1]",
            "1080p CAM/TS H.264 DD+",
        ),
        (
            "Film.2020.1080p.BluRay.x264-TC(AAC2.0)",
            "1080p CAM/TS H.264 AAC",
        ),
        (
            "Film.2020.1080p.BluRay.x264-TC[HDR x264]",
            "1080p CAM/TS HDR H.264",
        ),
        (
            "Film.2020.1080p.BluRay.x264-TC(DTS-HD MA)",
            "1080p CAM/TS H.264 DTS",
        ),
        ("Film.2020.1080p.BluRay.x264-TC[YTS]", "1080p BluRay H.264"),
        (
            "Film.2020.1080p.BluRay.x264-TC(credits)",
            "1080p BluRay H.264",
        ),
        (
            "Film.2020.1080p.BluRay.x264-TC[notHDR]",
            "1080p BluRay H.264",
        ),
        ("Film.2020.1080p.BluRay.x264-TS", "1080p BluRay H.264"),
        ("Film.2020.1080p.BluRay.x264-TS.mkv", "1080p BluRay H.264"),
        (
            "Film.2020.1080p.BluRay.x264-TS.HDR",
            "1080p CAM/TS HDR H.264",
        ),
        (
            "Film.2020.1080p.BluRay.x264.TS.HDR",
            "1080p CAM/TS HDR H.264",
        ),
        (
            "Film.2026.1080p.BluRay.x264.TS[HDR x264]",
            "1080p CAM/TS HDR H.264",
        ),
        (
            "Film.2026.1080p.BluRay.x264.TS(DTS-HD MA)",
            "1080p CAM/TS H.264 DTS",
        ),
        (
            "Film.2020.1080p.BluRay.x264-TS.DDP5.1",
            "1080p CAM/TS H.264 DD+",
        ),
        (
            "Film.2021.1080p.WEB-DL.DDP.5.1.H.264-R5",
            "1080p WEB-DL H.264 DD+",
        ),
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
    ] {
        assert_eq!(plain(release_quality(title)), expected, "{title}");
    }
    let cam = release_quality("Film.2024.Telesync.720p");
    assert!(
        cam.spans
            .iter()
            .any(|span| span.style.fg == Some(Color::Red))
    );
    let repeated = format!("Film.2026.1080p.BluRay.x264-TC{}", ".mkv".repeat(24));
    assert_eq!(plain(release_quality(&repeated)), "1080p BluRay H.264");
    assert_eq!(
        plain(release_quality(&(repeated + ".x264"))),
        "1080p CAM/TS H.264"
    );
}
