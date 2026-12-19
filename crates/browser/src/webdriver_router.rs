//! WebDriver's work goes to the renderer the frame's document is in: the
//! driver names a frame by the browser's id of it (`DevToolsFrameToken`),
//! which the frame keeps as its documents change renderer, and the frame
//! tree says where it is now. A renderer names frames its own way (a
//! `LocalFrameToken` below its local root, a proxy's `RemoteFrameToken`),
//! and answers in its local root's viewport: this changes each for the
//! driver's on the way. Chromium's chromedriver keeps a DevTools session
//! per frame in another process and finds the one to ask itself; machopo's
//! renderer does WebDriver's work natively, so the browser, which decides
//! where a frame's document goes, sends it there (as Firefox's Marionette
//! does by browsing context).

use gfx::RectF;
use protocol::webdriver::{ErrorKind, WebDriverCommand, WebDriverError, WebDriverValue};
use protocol::{DevToolsFrameToken, LocalFrameToken, RemoteFrameToken};

use crate::RendererId;
use crate::frame_tree::FrameTree;

/// Where a command for a frame goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) renderer: RendererId,
    /// The local root the frame's document hangs from there.
    pub(crate) root: LocalFrameToken,
    /// The frame as that local root's renderer names it: none for the local
    /// root itself.
    pub(crate) frame: Option<String>,
}

/// What of a command's answer is a place in its local root's viewport, to
/// be put in the tab's: moved by where each frame around it is in the one
/// embedding it, which that one's renderer says
/// (`WebDriverCommand::RemoteFrameViewport`), laid out as it answers. Viz's
/// hit test data has the same, but only of frames drawn already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Placed {
    Nothing,
    Point,
    Rect,
}

/// A command on its way: who may answer it, and how its answer is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AskedOf {
    pub(crate) renderer: RendererId,
    pub(crate) root: LocalFrameToken,
    pub(crate) placed: Placed,
}

/// What a request of WebDriver's on its way to a renderer is for.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Asking {
    /// The driver's command, by the driver's id of it.
    Command(u64),
    /// Where the frame a command's answer is in is, in the frame embedding
    /// it.
    Place(Placing),
}

impl Asking {
    /// The driver's id of the command it is for.
    pub(crate) fn command(&self) -> u64 {
        match self {
            Self::Command(id) => *id,
            Self::Place(placing) => placing.request_id,
        }
    }
}

/// A place on its way up the frames: the browser asked the renderer of
/// the frame embedding it where the frame it is in is.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Placing {
    /// The driver's command it answers, and the answer whose place this
    /// is.
    pub(crate) request_id: u64,
    pub(crate) value: WebDriverValue,
    pub(crate) placed: Placed,
    /// In the viewport of the frame asked about.
    pub(crate) place: RectF,
}

fn gone(what: impl std::fmt::Display) -> WebDriverError {
    WebDriverError::new(ErrorKind::NoSuchWindow, format!("no frame {what}"))
}

/// The [`FrameTreeNodeId`] for the frame the driver calls `frame` (the main
/// frame for none): "no such window" for a frame that has gone or a child
/// whose renderer crashed.
pub(crate) fn target_node(
    tree: &FrameTree,
    frame: Option<&str>,
) -> Result<crate::frame_tree::FrameTreeNodeId, WebDriverError> {
    let node = match frame {
        None => tree.root(),
        Some(id) => DevToolsFrameToken::parse(id)
            .and_then(|token| tree.node_of_devtools(token))
            .ok_or_else(|| gone(format_args!("{id:?}")))?,
    };
    tree.host(node)
        .filter(|host| node == tree.root() || !host.crashed)
        .ok_or_else(|| gone(format_args!("{frame:?}")))?;
    Ok(node)
}

/// The renderer and local root of the frame the driver calls `frame` (the
/// main frame for none): "no such window" for a frame that has gone, as
/// the renderer says of one of its own, or a child whose renderer crashed
/// (a crashed tab's commands wait for its next renderer, as before).
pub(crate) fn target(tree: &FrameTree, frame: Option<&str>) -> Result<Target, WebDriverError> {
    let node = target_node(tree, frame)?;
    let host = tree
        .host(node)
        .ok_or_else(|| gone(format_args!("{frame:?}")))?;
    Ok(Target {
        renderer: host.renderer_id(),
        root: host.local_root,
        frame: (!host.is_local_root()).then(|| host.local_token.to_string()),
    })
}

/// What of `command`'s answer is in its local root's viewport.
pub(crate) fn placed(command: &WebDriverCommand) -> Placed {
    match command {
        // Perform Actions' element origin is in the frame's own viewport.
        WebDriverCommand::ElementClickPoint {
            in_view_center_only: false,
            ..
        } => Placed::Point,
        WebDriverCommand::ElementScreenshotRect { .. } | WebDriverCommand::FrameViewport => {
            Placed::Rect
        }
        // The element's box, if it has one, beside its text.
        WebDriverCommand::Probe { .. } => Placed::Rect,
        _ => Placed::Nothing,
    }
}

/// `command` as `target`'s renderer takes it: a script's arguments name
/// windows its way. A window whose document isn't in that renderer is no
/// window a script there can be handed ("no such frame").
pub(crate) fn command_in(
    tree: &FrameTree,
    target: &Target,
    command: WebDriverCommand,
) -> Result<WebDriverCommand, WebDriverError> {
    Ok(match command {
        WebDriverCommand::ExecuteScript {
            body,
            args,
            is_async,
        } => WebDriverCommand::ExecuteScript {
            body,
            args: args
                .into_iter()
                .map(|arg| value_in(tree, target, arg))
                .collect::<Result<_, _>>()?,
            is_async,
        },
        other => other,
    })
}

fn value_in(
    tree: &FrameTree,
    target: &Target,
    value: WebDriverValue,
) -> Result<WebDriverValue, WebDriverError> {
    let no_frame =
        |id: &str| WebDriverError::new(ErrorKind::NoSuchFrame, format!("no frame {id:?}"));
    Ok(match value {
        WebDriverValue::Array(items) => WebDriverValue::Array(
            items
                .into_iter()
                .map(|item| value_in(tree, target, item))
                .collect::<Result<_, _>>()?,
        ),
        WebDriverValue::Object(properties) => WebDriverValue::Object(
            properties
                .into_iter()
                .map(|(name, value)| Ok((name, value_in(tree, target, value)?)))
                .collect::<Result<_, WebDriverError>>()?,
        ),
        // The tab's window: the renderer's top one only where the main
        // frame's document is.
        WebDriverValue::Window => {
            let main = self::target(tree, None)?;
            if main.renderer != target.renderer || main.root != target.root {
                return Err(no_frame("the tab's window"));
            }
            WebDriverValue::Window
        }
        WebDriverValue::Frame(id) => {
            let of = self::target(tree, Some(&id)).map_err(|_| no_frame(&id))?;
            // The main frame's window is the tab's, no frame's: its id
            // as a frame's is no frame (the tab's handle is that id).
            let main = DevToolsFrameToken::parse(&id) == Some(tree.root_devtools_token());
            if main || of.renderer != target.renderer || of.root != target.root {
                return Err(no_frame(&id));
            }
            match of.frame {
                None => WebDriverValue::Window,
                Some(local) => WebDriverValue::Frame(local),
            }
        }
        // The driver has no such value.
        WebDriverValue::RemoteFrame(id) => return Err(no_frame(&id)),
        other => other,
    })
}

/// A renderer's answer as the driver takes it: each window by its frame's
/// id. One the renderer names that isn't its own is "no such frame" (a
/// frame that went as the answer came, or a renderer naming another's).
pub(crate) fn value_out(
    tree: &FrameTree,
    asked: &AskedOf,
    value: WebDriverValue,
) -> Result<WebDriverValue, WebDriverError> {
    let no_frame =
        |id: &str| WebDriverError::new(ErrorKind::NoSuchFrame, format!("no frame {id:?}"));
    let id_of = |node| tree.devtools_token(node).map(|token| token.to_string());
    Ok(match value {
        WebDriverValue::Array(items) => WebDriverValue::Array(
            items
                .into_iter()
                .map(|item| value_out(tree, asked, item))
                .collect::<Result<_, _>>()?,
        ),
        WebDriverValue::Object(properties) => WebDriverValue::Object(
            properties
                .into_iter()
                .map(|(name, value)| Ok((name, value_out(tree, asked, value)?)))
                .collect::<Result<_, WebDriverError>>()?,
        ),
        // The renderer's top window is the tab's only where the main
        // frame's document is.
        WebDriverValue::Window => {
            if asked.root == tree.root_local_token() {
                WebDriverValue::Window
            } else {
                tree.node_of_local(asked.root)
                    .and_then(id_of)
                    .map(WebDriverValue::Frame)
                    .ok_or_else(|| no_frame("the renderer's top one"))?
            }
        }
        WebDriverValue::Frame(id) => LocalFrameToken::parse(&id)
            .and_then(|local| {
                let node = tree.node_of_local(local)?;
                let host = tree.host(node)?;
                (host.local_token == local
                    && host.renderer_id() == asked.renderer
                    && host.local_root == asked.root)
                    .then_some(node)
            })
            .and_then(id_of)
            .map(WebDriverValue::Frame)
            .ok_or_else(|| no_frame(&id))?,
        // The main frame's window is the tab's (a frame's `top`).
        WebDriverValue::RemoteFrame(id) => RemoteFrameToken::parse(&id)
            .and_then(|remote| tree.node_of_remote(asked.renderer, remote))
            .and_then(|node| {
                if node == tree.root() {
                    Some(WebDriverValue::Window)
                } else {
                    id_of(node).map(WebDriverValue::Frame)
                }
            })
            .ok_or_else(|| no_frame(&id))?,
        other => other,
    })
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "a float to a narrower float rounds (to an infinity past its range), and a place that isn't finite is refused where it is used"
)]
fn number(value: &WebDriverValue, name: &str) -> Option<f32> {
    let WebDriverValue::Object(properties) = value else {
        return None;
    };
    properties.iter().find_map(|(key, value)| match value {
        WebDriverValue::Number(n) if key == name => Some(*n as f32),
        _ => None,
    })
}

/// The place `value` gives (`{x, y}`, with `{width, height}` for a rect;
/// a point is a rect of no size), if it is one.
pub(crate) fn place_of(value: &WebDriverValue, placed: Placed) -> Option<RectF> {
    let (x, y) = (number(value, "x")?, number(value, "y")?);
    let (width, height) = match placed {
        Placed::Rect => (number(value, "width")?, number(value, "height")?),
        Placed::Point | Placed::Nothing => (0.0, 0.0),
    };
    Some(RectF::new(x, y, width, height))
}

/// `value`, an answer with a place, with the place at `rect`'s origin: its
/// other members (the size, an element's text) as they were.
pub(crate) fn placed_at(value: WebDriverValue, rect: RectF) -> WebDriverValue {
    let WebDriverValue::Object(mut properties) = value else {
        return value;
    };
    for (name, value) in &mut properties {
        match name.as_str() {
            "x" => *value = WebDriverValue::Number(f64::from(rect.x)),
            "y" => *value = WebDriverValue::Number(f64::from(rect.y)),
            _ => {}
        }
    }
    WebDriverValue::Object(properties)
}
