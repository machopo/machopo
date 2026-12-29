//! Authoritative browser-side verification and clamping of renderer-supplied
//! [`protocol::Unverified`] claims (Rule 8).
//!
//! Mirrors [`crate::origin_bound`] in the opposite direction: every URL,
//! origin, coordinate, or UI geometry arriving from a renderer arrives wrapped
//! in [`Unverified`] and is unpacked here against browser-authoritative state
//! (origin locks, storage keys, and local-root / tab viewports).

use gfx::{PointF, RectF, SizeF};
use protocol::network::{BoundedReferrerUrl, RequestDestination};
use protocol::renderer::{PopupMenu, TextInputState};
use protocol::reporting::WireQueuedReport;
use protocol::{BoundedUrl, Unverified};

use crate::bad_message::BadMessageReason;
use crate::site_info::{self, SiteInfo};

/// Fallback CSS-pixel coordinate cap when a local root has not yet reported
/// non-zero visual properties (prevents extreme floating-point values from
/// overflowing downstream layout/offset arithmetic).
const MAX_UNSIZED_COORD: f32 = 1_000_000.0;

/// Maximum magnitude accepted for a renderer-reported session-history viewport
/// scroll offset (CSS px). Both signs are permitted to preserve RTL and
/// vertical-rl negative scroll offsets.
pub(crate) const MAX_HISTORY_SCROLL_OFFSET: f32 = 10_000_000.0;

/// Minimum allowed CSS font size for a browser-drawn `<select>` popup menu.
pub(crate) const MIN_POPUP_FONT_SIZE: f32 = 1.0;

/// Maximum allowed CSS font size for a browser-drawn `<select>` popup menu.
pub(crate) const MAX_POPUP_FONT_SIZE: f32 = 128.0;

/// Default CSS font size used if a renderer sends a non-finite or non-positive
/// popup font size.
const DEFAULT_POPUP_FONT_SIZE: f32 = 13.0;

/// Validates a renderer-supplied `ChangeStorage.url` against the authoritative
/// `origin` of the opened `StorageKey` (Chromium's `StorageArea` origin
/// check):
/// - accepts any parseable URL whose `Url::origin()` matches `origin` (which
///   covers same-origin HTTP(S) documents and same-origin `blob:` documents),
/// - accepts `about:blank` and `about:srcdoc` (inherited same-origin frames
///   whose `document.URL` parses with an opaque origin), and
/// - rejects cross-origin, `javascript:`, or unparseable URLs (`None`).
pub(crate) fn verify_storage_url(
    claim: Unverified<BoundedUrl>,
    origin: &url::Origin,
) -> Option<BoundedUrl> {
    claim.verify_with(|raw| {
        let parsed = url::Url::parse(raw.as_str()).ok()?;
        let same_origin = parsed.origin() == *origin;
        let inherited_about =
            parsed.scheme() == "about" && matches!(parsed.path(), "blank" | "srcdoc");
        (same_origin || inherited_about).then_some(raw)
    })
}

/// Validates and sanitizes a renderer-supplied candidate referrer URL
/// (Chromium's `Referrer::SanitizeForRequest` plus strict `origin_lock`
/// enforcement for destinations where
/// [`RequestDestination::allows_cross_origin_referrer`] is `false`):
/// - forbids raw `Referer` headers inside `headers`,
/// - drops unparseable or non-HTTP(S) candidate URLs to `None`,
/// - for non-cross-origin destinations (`Empty`, `Worker`, `SharedWorker`,
///   etc.), forces `None` in opaque contexts and rejects any tuple-origin
///   mismatch against `lock` with [`BadMessageReason::InvalidReferrer`], and
/// - strips credentials and fragments for all accepted HTTP(S) URLs.
pub(crate) fn verify_referrer(
    claim: Option<&Unverified<BoundedReferrerUrl>>,
    destination: RequestDestination,
    headers: &[(String, String)],
    opaque: bool,
    lock: &str,
) -> Result<Option<BoundedReferrerUrl>, BadMessageReason> {
    if headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("referer"))
    {
        return Err(BadMessageReason::ReferrerHeaderFromRenderer);
    }
    let Some(claim) = claim else {
        return Ok(None);
    };
    claim.verify_ref(|raw| {
        let Ok(parsed) = url::Url::parse(raw) else {
            return Ok(None);
        };
        if !matches!(parsed.scheme(), "http" | "https") {
            return Ok(None);
        }
        if !destination.allows_cross_origin_referrer() {
            if opaque {
                return Ok(None);
            }
            let origin = parsed.origin();
            if !origin.is_tuple() || origin.ascii_serialization() != lock {
                return Err(BadMessageReason::InvalidReferrer);
            }
        }
        Ok(protocol::network::sanitize_referrer_url(raw))
    })
}

/// Validates a renderer-supplied `RouteMessageEvent.source_origin` against the
/// renderer's `SiteInfo` lock (Chromium's
/// `RFPH_POST_MESSAGE_INVALID_SOURCE_ORIGIN`).
pub(crate) fn verify_post_message_source_origin(
    claim: &Unverified<protocol::BoundedUrl>,
    lock: Option<&SiteInfo>,
) -> Result<protocol::BoundedUrl, BadMessageReason> {
    claim.verify_ref(|source_origin| {
        let origin = if source_origin == "null" {
            Some(url::Origin::new_opaque())
        } else {
            url::Url::parse(source_origin.as_str())
                .ok()
                .map(|url| url.origin())
                .filter(|origin| origin.ascii_serialization() == source_origin.as_str())
        };
        let allowed = origin.is_some_and(|origin| site_info::allows_origin(lock, &origin));
        if allowed {
            Ok(source_origin.clone())
        } else {
            Err(BadMessageReason::PostMessageInvalidSourceOrigin)
        }
    })
}

/// Validates and sanitizes a renderer-supplied [`WireQueuedReport`] against
/// the loader's authoritative origin before forwarding it to
/// `net::ReportingService`:
/// - rejects empty endpoint names or report types,
/// - validates `body_json` parses as a JSON object (`{...}`),
/// - strips fragment and credentials from `url` via
///   [`site::reporting::strip_url_for_reporting`] and drops any HTTP(S) report
///   URL claiming a different origin than `author_origin` (when non-opaque).
pub(crate) fn verify_queued_report(
    claim: Unverified<WireQueuedReport>,
    author_origin: &url::Origin,
    author_opaque: bool,
) -> Option<net::QueuedReport> {
    claim.verify_with(|raw| {
        let endpoint = raw.endpoint.into_inner();
        let report_type = raw.report_type.into_inner();
        let raw_url = raw.url.into_inner();
        let body_json = raw.body_json.into_inner();
        if endpoint.is_empty() || report_type.is_empty() {
            return None;
        }
        let parsed_body: serde_json::Value = serde_json::from_str(&body_json).ok()?;
        if !parsed_body.is_object() {
            return None;
        }
        let url = match url::Url::parse(&raw_url) {
            Ok(parsed) => {
                if matches!(parsed.scheme(), "http" | "https")
                    && !author_opaque
                    && parsed.origin() != *author_origin
                {
                    return None;
                }
                site::reporting::strip_url_for_reporting(&parsed)
            }
            Err(_) => {
                // Non-HTTP(S) stripped scheme tokens such as "about" / "data".
                if raw_url
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
                    && !raw_url.is_empty()
                {
                    raw_url
                } else {
                    return None;
                }
            }
        };
        Some(net::QueuedReport {
            endpoint,
            report_type,
            url,
            body_json,
        })
    })
}

/// Returns `true` if all four components of `rect` are finite and its extents
/// are non-negative.
fn rect_is_valid(rect: RectF) -> bool {
    rect.x.is_finite()
        && rect.y.is_finite()
        && rect.width.is_finite()
        && rect.height.is_finite()
        && rect.width >= 0.0
        && rect.height >= 0.0
}

/// Clamps an already-validated finite non-negative `rect` into `viewport`
/// (`0..=width`, `0..=height`) when `viewport` is known, or into finite safe
/// bounds when `viewport` is `None`.
pub(crate) fn clamp_rect_to_viewport(rect: RectF, viewport: Option<SizeF>) -> Option<RectF> {
    if !rect_is_valid(rect) {
        return None;
    }
    if let Some(vp) = viewport
        && vp.width.is_finite()
        && vp.height.is_finite()
        && vp.width >= 0.0
        && vp.height >= 0.0
    {
        let x = rect.x.clamp(0.0, vp.width);
        let y = rect.y.clamp(0.0, vp.height);
        let right = (rect.x + rect.width).clamp(x, vp.width);
        let bottom = (rect.y + rect.height).clamp(y, vp.height);
        return Some(RectF::new(
            x,
            y,
            (right - x).max(0.0),
            (bottom - y).max(0.0),
        ));
    }
    let x = rect.x.clamp(-MAX_UNSIZED_COORD, MAX_UNSIZED_COORD);
    let y = rect.y.clamp(-MAX_UNSIZED_COORD, MAX_UNSIZED_COORD);
    let width = rect.width.clamp(0.0, MAX_UNSIZED_COORD);
    let height = rect.height.clamp(0.0, MAX_UNSIZED_COORD);
    Some(RectF::new(x, y, width, height))
}

/// Validates and clamps an [`Unverified<RectF>`] in a local root's viewport
/// CSS coordinate space (`ScrollRectToVisibleInParent`).
pub(crate) fn clamp_local_rect(claim: Unverified<RectF>, viewport: Option<SizeF>) -> Option<RectF> {
    claim.verify_with(|rect| clamp_rect_to_viewport(rect, viewport))
}

/// Validates and clamps an [`Unverified<PointF>`] in a target local root's
/// viewport CSS coordinate space (`HitTestResult::Remote`).
pub(crate) fn clamp_local_point(
    claim: Unverified<PointF>,
    viewport: Option<SizeF>,
) -> Option<PointF> {
    claim.verify_with(|point| clamp_point_to_viewport(point, viewport))
}

/// Validates and clamps a renderer-supplied session-history viewport scroll
/// offset (`UpdateState.scroll_offset`). Rejects non-finite coordinates
/// (`None`), clamps finite values into
/// `[-MAX_HISTORY_SCROLL_OFFSET, MAX_HISTORY_SCROLL_OFFSET]` (allowing
/// negative offsets for RTL/vertical writing modes), and normalizes `-0.0` to
/// `0.0`.
pub(crate) fn verify_history_scroll_offset(claim: Unverified<PointF>) -> Option<PointF> {
    claim.verify_with(|point| {
        if !point.x.is_finite() || !point.y.is_finite() {
            return None;
        }
        let clamp = |v: f32| {
            let clamped = v.clamp(-MAX_HISTORY_SCROLL_OFFSET, MAX_HISTORY_SCROLL_OFFSET);
            if clamped == 0.0 { 0.0 } else { clamped }
        };
        Some(PointF::new(clamp(point.x), clamp(point.y)))
    })
}

/// Clamps a finite `point` into `viewport` (`0..=width`, `0..=height`) when
/// `viewport` is known, or into safe finite bounds when `viewport` is `None`.
pub(crate) fn clamp_point_to_viewport(point: PointF, viewport: Option<SizeF>) -> Option<PointF> {
    if !point.x.is_finite() || !point.y.is_finite() {
        return None;
    }
    if let Some(vp) = viewport
        && vp.width.is_finite()
        && vp.height.is_finite()
        && vp.width >= 0.0
        && vp.height >= 0.0
    {
        return Some(PointF::new(
            point.x.clamp(0.0, vp.width),
            point.y.clamp(0.0, vp.height),
        ));
    }
    Some(PointF::new(
        point.x.clamp(-MAX_UNSIZED_COORD, MAX_UNSIZED_COORD),
        point.y.clamp(-MAX_UNSIZED_COORD, MAX_UNSIZED_COORD),
    ))
}

/// Validates and clamps a renderer-supplied `<select>` [`PopupMenu`] into its
/// reporting local root's viewport and, after mapping into tab coordinates,
/// into the tab's web-view viewport (preventing cross-origin parent overlay
/// and browser-chrome spoofing).
pub(crate) fn verify_popup_menu(
    claim: Unverified<PopupMenu>,
    local_viewport: Option<SizeF>,
    map_to_tab: impl FnOnce(RectF) -> Option<RectF>,
    tab_viewport: Option<SizeF>,
) -> Option<PopupMenu> {
    claim.verify_with(|mut menu| {
        let local_bounds = clamp_rect_to_viewport(menu.bounds, local_viewport)?;
        let tab_bounds = map_to_tab(local_bounds)?;
        let clamped_tab_bounds = clamp_rect_to_viewport(tab_bounds, tab_viewport)?;
        menu.bounds = clamped_tab_bounds;
        menu.font_size = if menu.font_size.is_finite() && menu.font_size > 0.0 {
            menu.font_size
                .clamp(MIN_POPUP_FONT_SIZE, MAX_POPUP_FONT_SIZE)
        } else {
            DEFAULT_POPUP_FONT_SIZE
        };
        Some(menu)
    })
}

/// Where in the tab the box a clipboard read is asked beside is: what of it
/// shows in its local root's viewport, and of that in the tab's. For one that is
/// scrolled out of it, a point at the edge it is past.
pub(crate) fn verify_clipboard_anchor(
    claim: Unverified<RectF>,
    local_viewport: Option<SizeF>,
    map_to_tab: impl FnOnce(RectF) -> Option<RectF>,
    tab_viewport: Option<SizeF>,
) -> Option<RectF> {
    claim.verify_with(|focused| {
        let local_bounds = clamp_rect_to_viewport(focused, local_viewport)?;
        clamp_rect_to_viewport(map_to_tab(local_bounds)?, tab_viewport)
    })
}

/// Validates and clamps a renderer-supplied [`TextInputState`] into the
/// reporting local root's viewport CSS coordinate space.
pub(crate) fn verify_text_input_state(
    claim: Unverified<TextInputState>,
    local_viewport: Option<SizeF>,
) -> TextInputState {
    claim.verify_with(|state| {
        let mut sanitized = state.sanitized();
        sanitized.caret_rect = sanitized
            .caret_rect
            .and_then(|rect| clamp_rect_to_viewport(rect, local_viewport));
        sanitized
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gfx::Color;
    use protocol::renderer::{MenuItem, MenuItemKind};

    fn origin(raw: &str) -> url::Origin {
        url::Url::parse(raw).unwrap().origin()
    }

    #[test]
    fn verify_storage_url_accepts_same_origin_blob_and_about_and_rejects_cross_origin() {
        let a = origin("https://a.test/");
        for valid in [
            "https://a.test/path?q=1#frag",
            "blob:https://a.test/11111111-2222-3333-4444-555555555555",
            "about:blank",
            "about:srcdoc",
            "about:blank#hash",
        ] {
            let url = BoundedUrl::try_new(valid).unwrap();
            assert_eq!(
                verify_storage_url(Unverified::new(url.clone()), &a),
                Some(url),
                "expected {valid} to pass"
            );
        }

        for invalid in [
            "https://b.test/page",
            "http://a.test/page",
            "javascript:alert(1)",
            "data:text/html,hi",
            "about:crash",
            "",
            "not a url",
        ] {
            let url = BoundedUrl::try_new(invalid).unwrap();
            assert_eq!(
                verify_storage_url(Unverified::new(url), &a),
                None,
                "expected {invalid} to be rejected"
            );
        }
    }

    #[test]
    fn verify_referrer_enforces_lock_on_worker_and_empty_but_allows_script_style_image_font() {
        let foreign =
            Unverified::new(BoundedReferrerUrl::try_new("https://victim.test/secret").unwrap());
        for locked in [
            RequestDestination::Empty,
            RequestDestination::Worker,
            RequestDestination::SharedWorker,
        ] {
            assert_eq!(
                verify_referrer(Some(&foreign), locked, &[], false, "https://a.test"),
                Err(BadMessageReason::InvalidReferrer),
                "{locked:?} must reject cross-origin referrer"
            );
            assert_eq!(
                verify_referrer(Some(&foreign), locked, &[], true, "null"),
                Ok(None),
                "{locked:?} must strip referrer in opaque context"
            );
        }
        for cross_allowed in [
            RequestDestination::Style,
            RequestDestination::Image,
            RequestDestination::Font,
            RequestDestination::Script,
        ] {
            let out = verify_referrer(Some(&foreign), cross_allowed, &[], false, "https://a.test")
                .unwrap()
                .unwrap();
            assert_eq!(out.as_str(), "https://victim.test/secret");
        }
    }

    #[test]
    fn clamp_rect_and_popup_menu_reject_non_finite_and_clamp_to_viewports() {
        assert_eq!(
            clamp_local_rect(
                Unverified::new(RectF::new(f32::NAN, 0.0, 10.0, 10.0)),
                Some(SizeF::new(400.0, 300.0)),
            ),
            None
        );
        assert_eq!(
            clamp_local_rect(
                Unverified::new(RectF::new(0.0, 0.0, -5.0, 10.0)),
                Some(SizeF::new(400.0, 300.0)),
            ),
            None
        );
        // Partially offscreen rect is clamped inside local viewport rather than rejected.
        assert_eq!(
            clamp_local_rect(
                Unverified::new(RectF::new(-20.0, -10.0, 500.0, 400.0)),
                Some(SizeF::new(200.0, 100.0)),
            ),
            Some(RectF::new(0.0, 0.0, 200.0, 100.0))
        );

        let menu = PopupMenu {
            bounds: RectF::new(-50.0, -80.0, 900.0, 50.0),
            font_size: 9999.0,
            color: Color::BLACK,
            items: vec![MenuItem {
                label: "a".to_owned(),
                kind: MenuItemKind::Option,
                enabled: true,
                rtl: false,
            }],
            selected: Some(0),
            right_aligned: false,
        };
        let verified = verify_popup_menu(
            Unverified::new(menu),
            Some(SizeF::new(200.0, 150.0)),
            |local| Some(local.offset(100.0, 80.0)),
            Some(SizeF::new(800.0, 600.0)),
        )
        .unwrap();
        assert_eq!(verified.bounds, RectF::new(100.0, 80.0, 200.0, 0.0));
        assert_eq!(verified.font_size, MAX_POPUP_FONT_SIZE);

        let nan_font = PopupMenu {
            bounds: RectF::new(10.0, 10.0, 50.0, 20.0),
            font_size: f32::NAN,
            color: Color::BLACK,
            items: Vec::new(),
            selected: None,
            right_aligned: false,
        };
        let verified_nan = verify_popup_menu(
            Unverified::new(nan_font),
            Some(SizeF::new(200.0, 150.0)),
            Some,
            Some(SizeF::new(800.0, 600.0)),
        )
        .unwrap();
        assert_eq!(verified_nan.font_size, DEFAULT_POPUP_FONT_SIZE);
    }

    #[test]
    fn verify_clipboard_anchor_is_what_of_the_box_shows_in_the_tab() {
        let anchor = |x, y, width, height| {
            verify_clipboard_anchor(
                Unverified::new(RectF::new(x, y, width, height)),
                Some(SizeF::new(200.0, 150.0)),
                |local| Some(local.offset(700.0, 80.0)),
                Some(SizeF::new(800.0, 600.0)),
            )
        };
        assert_eq!(
            anchor(10.0, 20.0, 30.0, 40.0),
            Some(RectF::new(710.0, 100.0, 30.0, 40.0))
        );
        // Its frame shows a part of it, and the tab a part of the frame.
        assert_eq!(
            anchor(-10.0, 20.0, 500.0, 400.0),
            Some(RectF::new(700.0, 100.0, 100.0, 130.0))
        );
        assert_eq!(
            anchor(-300.0, 20.0, 30.0, 40.0),
            Some(RectF::new(700.0, 100.0, 0.0, 40.0)),
            "scrolled out"
        );
        assert_eq!(anchor(f32::NAN, 20.0, 30.0, 40.0), None);
        assert_eq!(
            verify_clipboard_anchor(
                Unverified::new(RectF::new(1.0, 1.0, 1.0, 1.0)),
                Some(SizeF::new(200.0, 150.0)),
                |_| None,
                Some(SizeF::new(800.0, 600.0)),
            ),
            None,
            "a frame that isn't drawn"
        );
    }

    #[test]
    fn verify_text_input_state_clamps_caret_to_local_viewport() {
        let state = TextInputState {
            editable: true,
            ime_enabled: true,
            caret_rect: Some(RectF::new(-30.0, -90.0, 40.0, 100.0)),
        };
        let verified =
            verify_text_input_state(Unverified::new(state), Some(SizeF::new(300.0, 200.0)));
        assert_eq!(verified.caret_rect, Some(RectF::new(0.0, 0.0, 10.0, 10.0)));
    }

    #[test]
    fn verify_history_scroll_offset_validates_clamps_and_preserves_rtl_negative() {
        assert_eq!(
            verify_history_scroll_offset(Unverified::new(PointF::new(42.5, 180.0))),
            Some(PointF::new(42.5, 180.0))
        );
        // RTL / vertical-rl negative offsets are preserved.
        assert_eq!(
            verify_history_scroll_offset(Unverified::new(PointF::new(-320.0, 15.0))),
            Some(PointF::new(-320.0, 15.0))
        );
        // Negative zero is normalized to +0.0.
        let zero = verify_history_scroll_offset(Unverified::new(PointF::new(-0.0, -0.0))).unwrap();
        assert!(zero.x.is_sign_positive() && zero.y.is_sign_positive());
        // Extreme finite coordinates clamp to ±MAX_HISTORY_SCROLL_OFFSET.
        assert_eq!(
            verify_history_scroll_offset(Unverified::new(PointF::new(1e12, -1e12))),
            Some(PointF::new(
                MAX_HISTORY_SCROLL_OFFSET,
                -MAX_HISTORY_SCROLL_OFFSET
            ))
        );
        // Non-finite coordinates are rejected.
        for bad in [
            PointF::new(f32::NAN, 0.0),
            PointF::new(0.0, f32::NAN),
            PointF::new(f32::INFINITY, 10.0),
            PointF::new(10.0, f32::NEG_INFINITY),
        ] {
            assert_eq!(verify_history_scroll_offset(Unverified::new(bad)), None);
        }
    }

    #[test]
    fn verify_queued_report_checks_origin_strips_url_and_validates_json_object() {
        use protocol::reporting::{
            BoundedEndpointName, BoundedReportBodyJson, BoundedReportType, BoundedReportUrl,
        };
        let origin = url::Url::parse("https://a.example/").unwrap().origin();
        let make = |endpoint: &str, report_type: &str, url: &str, body_json: &str| {
            Unverified::new(WireQueuedReport {
                endpoint: BoundedEndpointName::try_new(endpoint).unwrap(),
                report_type: BoundedReportType::try_new(report_type).unwrap(),
                url: BoundedReportUrl::try_new(url).unwrap(),
                body_json: BoundedReportBodyJson::try_new(body_json).unwrap(),
            })
        };

        let ok = verify_queued_report(
            make(
                "default",
                "csp-violation",
                "https://user:pass@a.example/page.html?q=1#frag",
                r#"{"blockedURL":"https://evil.example/"}"#,
            ),
            &origin,
            false,
        )
        .unwrap();
        assert_eq!(ok.endpoint, "default");
        assert_eq!(ok.url, "https://a.example/page.html?q=1");

        // Cross-origin report URL is rejected.
        assert_eq!(
            verify_queued_report(
                make(
                    "default",
                    "test",
                    "https://evil.example/page",
                    r#"{"message":"x"}"#
                ),
                &origin,
                false,
            ),
            None
        );
        // Non-object JSON body is rejected.
        assert_eq!(
            verify_queued_report(
                make("default", "test", "https://a.example/page", r#"[1,2,3]"#),
                &origin,
                false,
            ),
            None
        );
        // Empty endpoint or report type is rejected.
        assert_eq!(
            verify_queued_report(
                make("", "test", "https://a.example/page", r#"{"message":"x"}"#),
                &origin,
                false,
            ),
            None
        );
    }
}
