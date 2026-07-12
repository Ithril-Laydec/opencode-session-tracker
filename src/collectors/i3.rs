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
    let tree = match runner.run("i3-msg", &args) {
        Ok(tree) => tree,
        Err(AdapterError::Missing | AdapterError::Unavailable) => {
            return CollectorOutcome::TransientError
        }
    };
    let tree = match serde_json::from_str(&tree) {
        Ok(tree) => tree,
        Err(_) => return CollectorOutcome::TransientError,
    };
    let mut locations = Vec::new();
    if collect_locations(&tree, None, None, x11_window, &mut locations).is_err() {
        return CollectorOutcome::TransientError;
    }
    match locations.as_slice() {
        [location] => CollectorOutcome::Live(location.clone()),
        _ => CollectorOutcome::Absent,
    }
}

fn collect_locations(
    node: &Value,
    monitor: Option<&str>,
    workspace: Option<u32>,
    x11_window: u64,
    locations: &mut Vec<Location>,
) -> Result<(), ()> {
    let object = node.as_object().ok_or(())?;
    let node_type = object.get("type").and_then(Value::as_str);
    let monitor = if node_type == Some("output") {
        Some(object.get("name").and_then(Value::as_str).ok_or(())?)
    } else {
        monitor
    };
    let workspace = if node_type == Some("workspace") {
        object
            .get("num")
            .and_then(Value::as_u64)
            .and_then(|number| u32::try_from(number).ok())
    } else {
        workspace
    };
    if node_type == Some("workspace") && workspace.is_none() {
        return Err(());
    }
    if let Some(window) = object.get("window") {
        if !window.is_null() {
            let window = window.as_u64().ok_or(())?;
            if window == x11_window {
                locations.push(Location::new(workspace.ok_or(())?, monitor.ok_or(())?));
            }
        }
    }
    for children in ["nodes", "floating_nodes"] {
        let Some(children) = object.get(children) else {
            continue;
        };
        for child in children.as_array().ok_or(())? {
            collect_locations(child, monitor, workspace, x11_window, locations)?;
        }
    }
    Ok(())
}
