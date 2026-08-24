use serde_json::Value;

use crate::{
    collectors::{proc::AdapterError, CollectorOutcome, CommandRunner},
    domain::Location,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LocationObservation {
    Unchanged,
    Moved(Location),
}

pub fn observe_location(
    previous: Option<&Location>,
    resolved: CollectorOutcome<Location>,
) -> Option<LocationObservation> {
    match resolved {
        CollectorOutcome::Live(location) if previous == Some(&location) => {
            Some(LocationObservation::Unchanged)
        }
        CollectorOutcome::Live(location) => Some(LocationObservation::Moved(location)),
        CollectorOutcome::Absent | CollectorOutcome::TransientError => None,
    }
}

pub fn resolve_window_location(
    runner: &impl CommandRunner,
    x11_window: u64,
) -> CollectorOutcome<Location> {
    let args = vec!["-t".into(), "get_tree".into()];
    let output = match runner.run("i3-msg", &args) {
        Ok(output) => output,
        Err(AdapterError::Missing | AdapterError::Unavailable) => {
            return CollectorOutcome::TransientError
        }
    };
    if output.status != Some(0) {
        return CollectorOutcome::TransientError;
    }
    let tree = match serde_json::from_str(&output.stdout) {
        Ok(tree) => tree,
        Err(_) => return CollectorOutcome::TransientError,
    };
    let mut result = LocationWalk::default();
    collect_locations(&tree, None, None, false, x11_window, &mut result);
    if result.malformed_target {
        return CollectorOutcome::TransientError;
    }
    match (result.target_matches, result.locations.as_slice()) {
        (1, [location]) => CollectorOutcome::Live(location.clone()),
        _ => CollectorOutcome::Absent,
    }
}

#[derive(Default)]
struct LocationWalk {
    locations: Vec<Location>,
    target_matches: usize,
    malformed_target: bool,
}

fn collect_locations(
    node: &Value,
    monitor: Option<&str>,
    workspace: Option<u32>,
    malformed_ancestor: bool,
    x11_window: u64,
    result: &mut LocationWalk,
) {
    let Some(object) = node.as_object() else {
        return;
    };
    let node_type = object.get("type").and_then(Value::as_str);
    let (monitor, malformed_ancestor) = if node_type == Some("output") {
        match object.get("name").and_then(Value::as_str) {
            Some(name) => (Some(name), malformed_ancestor),
            None => (monitor, true),
        }
    } else {
        (monitor, malformed_ancestor)
    };
    let (workspace, malformed_ancestor) = if node_type == Some("workspace") {
        match object.get("num") {
            Some(value) if value.as_i64().is_some_and(|number| number < 0) => {
                (None, malformed_ancestor)
            }
            Some(value) => match value.as_u64().and_then(|number| u32::try_from(number).ok()) {
                Some(number) => (Some(number), malformed_ancestor),
                None => (None, malformed_ancestor),
            },
            None => (None, malformed_ancestor),
        }
    } else {
        (workspace, malformed_ancestor)
    };
    if let Some(window) = object.get("window") {
        if !window.is_null() {
            let is_target = window.as_u64() == Some(x11_window)
                || window.as_str().and_then(|value| value.parse::<u64>().ok()) == Some(x11_window);
            if is_target {
                result.target_matches += 1;
                if window.as_u64().is_none() || malformed_ancestor {
                    result.malformed_target = true;
                } else if let (Some(workspace), Some(monitor)) = (workspace, monitor) {
                    result.locations.push(Location::new(workspace, monitor));
                }
            }
        }
    }
    for children in ["nodes", "floating_nodes"] {
        let Some(children) = object.get(children) else {
            continue;
        };
        let Some(children) = children.as_array() else {
            continue;
        };
        for child in children {
            collect_locations(
                child,
                monitor,
                workspace,
                malformed_ancestor,
                x11_window,
                result,
            );
        }
    }
}
