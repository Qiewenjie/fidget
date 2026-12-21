//! Tool types and shared logic for the MCP server: Expression (play a
//! Behavior), Sensing (list windows) and Identity (list Instances). No tool
//! posts input events (ADR-0003); a denylist filters sensing.

use serde::{Deserialize, Serialize};

use crate::display::Whereabouts;
use crate::engine::{
    AnimationSource, BehaviorProposal, Direction, MoveRefusal, MoveRequest, Point,
};
use crate::window_source::Rect;

/// Tool result for the `play_behavior` tool.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayBehaviorResult {
    pub success: bool,
    pub behavior: String,
    /// Why the Expression did not land, when `success` is false: the bool alone
    /// cannot tell "it played" from "there was nobody to play it", and a stdio
    /// Harness runs against an empty roster.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Tool result for the `move` tool.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveResult {
    /// The Engine took the walk, which says nothing about arriving. A grab, a
    /// fall, a poke or an edge can end it early.
    pub started: bool,
    /// Why the walk did not start, when `started` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Live handle for acting on Character Instances.
pub trait ExpressionHandle {
    /// Enqueue a BehaviorProposal onto the Instance with the given id.
    /// Returns true if that id was live and the proposal was queued.
    fn enqueue(&mut self, instance_id: &str, proposal: BehaviorProposal) -> bool;

    /// Hand the Instance with the given id a move, and return the Engine's
    /// verdict now rather than a tick later. `None` when no Instance has that id.
    fn start_move(
        &mut self,
        instance_id: &str,
        request: MoveRequest,
        source: AnimationSource,
    ) -> Option<Result<(), MoveRefusal>>;
}

/// Tool result for the `list_windows` tool.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowInfo {
    /// Absent without the window-names consent, which covers owner and title
    /// alike.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ListWindowsResult {
    pub windows: Vec<WindowInfo>,
}

/// Tool result for the `describe_screen` tool.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DescribeScreenResult {
    pub description: String,
}

/// Tool result for the `list_instances` tool. The three prompts are the
/// Character Prompt layers the Prompt tab shows, so a session that never
/// heard its opening can read them back (ADR-0012).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceInfo {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub app_instructions: String,
    #[serde(default)]
    pub personality_prompt: String,
    #[serde(default)]
    pub instance_prompt: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListInstancesResult {
    pub instances: Vec<InstanceInfo>,
}

/// Configuration for what to exclude from sensing results.
#[derive(Clone, Debug, Default)]
pub struct DenyList {
    /// Application names to exclude from sensing results.
    pub excluded_applications: Vec<String>,
}

impl DenyList {
    pub fn allows(&self, application: &str) -> bool {
        !self
            .excluded_applications
            .iter()
            .any(|excluded| excluded.eq_ignore_ascii_case(application))
    }
}

pub fn list_instances(instances: &[InstanceInfo]) -> ListInstancesResult {
    ListInstancesResult {
        instances: instances.to_vec(),
    }
}

/// One Instance's feet, for the whereabouts report.
pub struct FeetAt {
    pub id: String,
    pub name: String,
    pub at: Point,
}

/// One connected display. Origin and size are in `WhereaboutsReport::unit`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConnectedDisplay {
    pub index: usize,
    pub name: Option<String>,
    pub origin_x: f64,
    pub origin_y: f64,
    pub width: f64,
    pub height: f64,
}

/// Where one Instance is. `x` and `y` are already in that display's frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InstanceWhere {
    pub id: String,
    pub name: String,
    pub on_display: Option<usize>,
    pub other_displays: Vec<usize>,
    pub x: Option<f64>,
    pub y: Option<f64>,
}

/// What `whereabouts` returns. A caller does not convert coordinates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WhereaboutsReport {
    pub unit: String,
    pub displays: Vec<ConnectedDisplay>,
    pub instances: Vec<InstanceWhere>,
}

/// Displays, which one each Instance is on, and its feet in that display.
pub fn whereabouts(
    frames: &[Rect],
    usable: &[Rect],
    names: &[Option<String>],
    instances: &[FeetAt],
) -> WhereaboutsReport {
    let displays = frames
        .iter()
        .enumerate()
        .map(|(index, frame)| ConnectedDisplay {
            index,
            name: names.get(index).and_then(Clone::clone),
            origin_x: frame.x,
            origin_y: frame.y,
            width: frame.width,
            height: frame.height,
        })
        .collect::<Vec<_>>();
    let every: Vec<usize> = (0..displays.len()).collect();
    let instances = instances
        .iter()
        .map(|spot| {
            let here = Whereabouts::locate(spot.at, frames, usable);
            let on_display = here.current().map(|display| display.index());
            let place = here.placement();
            InstanceWhere {
                id: spot.id.clone(),
                name: spot.name.clone(),
                on_display,
                other_displays: every
                    .iter()
                    .copied()
                    .filter(|index| Some(*index) != on_display)
                    .collect(),
                x: place.map(|place| place.x()),
                y: place.map(|place| place.y()),
            }
        })
        .collect();

    WhereaboutsReport {
        unit: "points".to_string(),
        displays,
        instances,
    }
}

pub(crate) use helpers::{resolve_target_instance, TargetResolution};

/// The refusal when several Instances run and a call names none.
pub(crate) const AMBIGUOUS_INSTANCE: &str =
    "Several Character Instances are running; name one with \
     instance_id. Call list_instances to find each one's instance_id.";

mod helpers {
    use crate::engine::{AnimationSource, BehaviorProposal, MoveRequest};
    use crate::tools::{DenyList, ExpressionHandle, InstanceInfo};
    use crate::window_source::{WindowRect, WindowSource};

    /// Denylist-filtered windows from the source, shared by `list_windows` and
    /// `describe_screen`.
    pub fn filtered_windows_snapshot(
        source: &dyn WindowSource,
        denylist: &DenyList,
    ) -> Vec<WindowRect> {
        let geometry = source.snapshot();
        geometry
            .windows
            .into_iter()
            // Without names consent there is no owner to match, so an exclusion
            // cannot apply and the window stays in as a rectangle. The list
            // exists to hide the name, and the consent has already withheld it.
            .filter(|w| {
                w.owner
                    .as_deref()
                    .is_none_or(|owner| denylist.allows(owner))
            })
            .collect()
    }

    /// Resolve the Instance an Expression tool acts on, and the handle that
    /// reaches it.
    fn reach_instance<'h>(
        instance_id: Option<&str>,
        roster: &[InstanceInfo],
        expression: Option<&'h mut dyn ExpressionHandle>,
    ) -> Result<(String, &'h mut dyn ExpressionHandle), String> {
        let target_id = match resolve_target_instance(instance_id, roster) {
            TargetResolution::Resolved(id) => id,
            TargetResolution::NoInstances => {
                return Err(
                    "No Character Instance is running, so nothing changed on screen".to_string(),
                );
            }
            TargetResolution::AmbiguousTarget => {
                return Err(super::AMBIGUOUS_INSTANCE.to_string());
            }
        };

        // No handle means the Expression lands nowhere. The Harness probe and
        // the tests call dispatch this way. The stdio shim relays to the app,
        // which has a handle.
        let Some(handle) = expression else {
            return Err(
                "No live connection to the running app, so nothing changed on screen".to_string(),
            );
        };
        Ok((target_id, handle))
    }

    /// The roster is a snapshot, so an Instance can retire between resolving
    /// it and reaching it. Saying so is the same honesty the empty roster gets.
    fn no_longer_running(target_id: &str) -> String {
        format!("Character Instance {target_id} is no longer running, so nothing changed on screen")
    }

    /// The `Err` is the whole answer a Harness gets when the Expression lands
    /// nowhere, so it names the reason rather than a code.
    pub fn enqueue_expression(
        instance_id: Option<&str>,
        roster: &[InstanceInfo],
        expression: Option<&mut dyn ExpressionHandle>,
        proposal: BehaviorProposal,
    ) -> Result<(), String> {
        let (target_id, handle) = reach_instance(instance_id, roster, expression)?;
        if !handle.enqueue(&target_id, proposal) {
            return Err(no_longer_running(&target_id));
        }
        Ok(())
    }

    /// The Engine's refusal is the `Err`, in its own words.
    pub fn start_move(
        instance_id: Option<&str>,
        roster: &[InstanceInfo],
        expression: Option<&mut dyn ExpressionHandle>,
        request: MoveRequest,
        source: AnimationSource,
    ) -> Result<(), String> {
        let (target_id, handle) = reach_instance(instance_id, roster, expression)?;
        match handle.start_move(&target_id, request, source) {
            Some(Ok(())) => Ok(()),
            Some(Err(refusal)) => Err(refusal.to_string()),
            None => Err(no_longer_running(&target_id)),
        }
    }

    /// Which Instance a call that may omit `instance_id` acts on.
    pub(crate) enum TargetResolution {
        Resolved(String),
        NoInstances,
        AmbiguousTarget,
    }

    /// `dispatch` already refused an id the roster does not carry.
    pub(crate) fn resolve_target_instance(
        instance_id: Option<&str>,
        roster: &[InstanceInfo],
    ) -> TargetResolution {
        match instance_id {
            Some(id) => TargetResolution::Resolved(id.to_string()),
            None => match roster.len() {
                0 => TargetResolution::NoInstances,
                1 => TargetResolution::Resolved(roster[0].id.clone()),
                _ => TargetResolution::AmbiguousTarget,
            },
        }
    }
}

/// Play a named Behavior. `direction` aims a walk, and `None` keeps the
/// heading the sprite last had.
pub(crate) fn play_behavior(
    behavior: &str,
    direction: Option<Direction>,
    instance_id: Option<&str>,
    roster: &[InstanceInfo],
    expression: Option<&mut dyn ExpressionHandle>,
    source: AnimationSource,
) -> PlayBehaviorResult {
    if behavior.is_empty() {
        return PlayBehaviorResult {
            success: false,
            behavior: behavior.to_string(),
            reason: Some("The behavior name is empty".to_string()),
        };
    }

    let proposal = BehaviorProposal {
        behavior: behavior.to_string(),
        dialogue: None,
        direction,
        source,
    };

    let reason = helpers::enqueue_expression(instance_id, roster, expression, proposal).err();

    PlayBehaviorResult {
        success: reason.is_none(),
        behavior: behavior.to_string(),
        reason,
    }
}

/// Start a walk. `started` is the Engine's own answer, given before this
/// returns, and says nothing about arrival.
pub(crate) fn move_instance(
    request: MoveRequest,
    instance_id: Option<&str>,
    roster: &[InstanceInfo],
    expression: Option<&mut dyn ExpressionHandle>,
    source: AnimationSource,
) -> MoveResult {
    let reason = helpers::start_move(instance_id, roster, expression, request, source).err();
    MoveResult {
        started: reason.is_none(),
        reason,
    }
}

/// List visible windows with bounds, and their names under consent.
pub(crate) fn list_windows(
    window_source: &dyn crate::window_source::WindowSource,
    denylist: &DenyList,
) -> ListWindowsResult {
    let windows = helpers::filtered_windows_snapshot(window_source, denylist);
    ListWindowsResult {
        windows: windows
            .into_iter()
            .map(|w| WindowInfo {
                owner: w.owner,
                title: w.title,
                x: w.bounds.x,
                y: w.bounds.y,
                width: w.bounds.width,
                height: w.bounds.height,
            })
            .collect(),
    }
}

/// Describe what is on screen (v1: window metadata only).
pub(crate) fn describe_screen(
    window_source: &dyn crate::window_source::WindowSource,
    denylist: &DenyList,
) -> DescribeScreenResult {
    let windows = helpers::filtered_windows_snapshot(window_source, denylist);
    let description = if windows.is_empty() {
        "No windows are visible.".to_string()
    } else {
        let mut parts = vec![format!("{} visible windows:", windows.len())];
        for window in &windows {
            let title_part = window
                .title
                .as_ref()
                .map(|t| format!(" ({})", t))
                .unwrap_or_default();
            parts.push(format!(
                "- {}{} at ({:.0}, {:.0}), size {:.0}x{:.0}",
                window.owner.as_deref().unwrap_or("window"),
                title_part,
                window.bounds.x,
                window.bounds.y,
                window.bounds.width,
                window.bounds.height
            ));
        }
        parts.join("\n")
    };
    DescribeScreenResult { description }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denylist_match_is_case_insensitive() {
        let denylist = DenyList {
            excluded_applications: vec!["1Password".to_string()],
        };

        assert!(!denylist.allows("1password"));
        assert!(!denylist.allows("1Password"));
        assert!(!denylist.allows("1PASSWORD"));
        assert!(denylist.allows("Terminal"));
    }

    #[test]
    fn describe_screen_when_no_windows_are_visible_returns_message() {
        use crate::window_source::{Capabilities, FakeWindowSource, Rect, WorldGeometry};

        let source = FakeWindowSource {
            capabilities: Capabilities {
                window_geometry: true,
                absolute_positioning: true,
            },
            geometry: WorldGeometry {
                usable_frames: vec![Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 1920.0,
                    height: 1080.0,
                }],
                windows: vec![],
                dock: None,
            },
        };
        let denylist = DenyList::default();

        let result = describe_screen(&source, &denylist);

        assert_eq!(result.description, "No windows are visible.");
    }

    #[test]
    fn list_windows_includes_titles_when_present() {
        use crate::window_source::{
            Capabilities, FakeWindowSource, Rect, WindowRect, WorldGeometry,
        };

        let source = FakeWindowSource {
            capabilities: Capabilities {
                window_geometry: true,
                absolute_positioning: true,
            },
            geometry: WorldGeometry {
                usable_frames: vec![Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 1920.0,
                    height: 1080.0,
                }],
                windows: vec![
                    WindowRect {
                        id: 1,
                        bounds: Rect {
                            x: 10.0,
                            y: 20.0,
                            width: 800.0,
                            height: 600.0,
                        },
                        owner: Some("Terminal".to_string()),
                        title: Some("bash".to_string()),
                        layer: 0,
                    },
                    WindowRect {
                        id: 2,
                        bounds: Rect {
                            x: 100.0,
                            y: 200.0,
                            width: 1200.0,
                            height: 800.0,
                        },
                        owner: Some("Safari".to_string()),
                        title: None,
                        layer: 0,
                    },
                ],
                dock: None,
            },
        };

        let result = list_windows(&source, &DenyList::default());

        assert_eq!(result.windows.len(), 2);
        assert_eq!(result.windows[0].owner, Some("Terminal".to_string()));
        assert_eq!(result.windows[0].title, Some("bash".to_string()));
        assert_eq!(result.windows[1].owner, Some("Safari".to_string()));
        assert_eq!(result.windows[1].title, None);
    }

    /// Without the window-names consent both names stay behind and the tools
    /// still report geometry. `owner` is omitted from the JSON rather than sent
    /// empty, so a Harness reads an absent name as absent.
    #[test]
    fn a_nameless_window_reports_its_geometry_and_no_owner() {
        use crate::window_source::{
            Capabilities, FakeWindowSource, Rect, WindowRect, WorldGeometry,
        };

        let source = FakeWindowSource {
            capabilities: Capabilities {
                window_geometry: true,
                absolute_positioning: true,
            },
            geometry: WorldGeometry {
                usable_frames: vec![Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 1920.0,
                    height: 1080.0,
                }],
                windows: vec![WindowRect {
                    id: 1,
                    bounds: Rect {
                        x: 10.0,
                        y: 20.0,
                        width: 800.0,
                        height: 600.0,
                    },
                    owner: None,
                    title: None,
                    layer: 0,
                }],
                dock: None,
            },
        };

        let listed = list_windows(&source, &DenyList::default());
        assert_eq!(listed.windows.len(), 1);
        assert_eq!(listed.windows[0].owner, None);
        assert_eq!(listed.windows[0].width, 800.0);
        assert_eq!(
            serde_json::to_string(&listed.windows[0]).expect("the window serializes"),
            r#"{"x":10.0,"y":20.0,"width":800.0,"height":600.0}"#
        );

        assert_eq!(
            describe_screen(&source, &DenyList::default()).description,
            "1 visible windows:\n- window at (10, 20), size 800x600"
        );

        // An exclusion matches a name, and there is no name to match, so the
        // rectangle stays. The name it would have hidden is withheld already.
        let excluding = DenyList {
            excluded_applications: vec!["Terminal".to_string()],
        };
        assert_eq!(list_windows(&source, &excluding).windows.len(), 1);
    }

    #[test]
    fn describe_screen_includes_titles_in_parentheses() {
        use crate::window_source::{
            Capabilities, FakeWindowSource, Rect, WindowRect, WorldGeometry,
        };

        let source = FakeWindowSource {
            capabilities: Capabilities {
                window_geometry: true,
                absolute_positioning: true,
            },
            geometry: WorldGeometry {
                usable_frames: vec![Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 1920.0,
                    height: 1080.0,
                }],
                windows: vec![
                    WindowRect {
                        id: 1,
                        bounds: Rect {
                            x: 10.0,
                            y: 20.0,
                            width: 800.0,
                            height: 600.0,
                        },
                        owner: Some("Terminal".to_string()),
                        title: Some("bash".to_string()),
                        layer: 0,
                    },
                    WindowRect {
                        id: 2,
                        bounds: Rect {
                            x: 100.0,
                            y: 200.0,
                            width: 1200.0,
                            height: 800.0,
                        },
                        owner: Some("Safari".to_string()),
                        title: None,
                        layer: 0,
                    },
                ],
                dock: None,
            },
        };

        let result = describe_screen(&source, &DenyList::default());

        assert!(result.description.contains("2 visible windows"));
        assert!(result.description.contains("Terminal (bash)"));
        assert!(result.description.contains("Safari at"));
        assert!(!result.description.contains("Safari ()"));
    }

    #[test]
    fn whereabouts_names_the_display_the_feet_are_on_and_the_others() {
        let frames = [
            Rect {
                x: 0.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
            },
            Rect {
                x: 1920.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
            },
        ];
        let names = [Some("Built-in".to_string()), None];
        let instances = [FeetAt {
            id: "pip".to_string(),
            name: "Pip".to_string(),
            at: Point {
                x: 2000.0,
                y: 100.0,
            },
        }];

        let report = whereabouts(&frames, &frames, &names, &instances);

        assert_eq!(report.unit, "points");
        assert_eq!(report.displays.len(), 2);
        assert_eq!(report.displays[0].name.as_deref(), Some("Built-in"));
        assert_eq!(report.displays[0].origin_x, 0.0);
        assert_eq!(report.displays[0].width, 1920.0);
        assert_eq!(report.displays[0].height, 1080.0);
        assert_eq!(report.displays[1].name, None);
        assert_eq!(report.displays[1].origin_x, 1920.0);
        assert_eq!(report.displays[1].origin_y, 0.0);
        let here = &report.instances[0];
        assert_eq!(here.on_display, Some(1));
        assert_eq!(here.other_displays, vec![0]);
        assert_eq!(here.x, Some(80.0));
        assert_eq!(here.y, Some(100.0));
    }

    #[test]
    fn whereabouts_off_every_display_lists_them_all_as_other() {
        let frames = [
            Rect {
                x: 0.0,
                y: 0.0,
                width: 1000.0,
                height: 1080.0,
            },
            Rect {
                x: 1200.0,
                y: 0.0,
                width: 1000.0,
                height: 1080.0,
            },
        ];
        let instances = [FeetAt {
            id: "pip".to_string(),
            name: "Pip".to_string(),
            at: Point {
                x: 1100.0,
                y: 100.0,
            },
        }];

        let report = whereabouts(&frames, &frames, &[], &instances);
        let here = &report.instances[0];

        assert_eq!(here.on_display, None);
        assert_eq!(here.other_displays, vec![0, 1]);
        assert_eq!(here.x, None);
        assert_eq!(here.y, None);
    }
}
