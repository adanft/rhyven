//! Registry and output protocol listener definitions.

use super::*;

pub(crate) static REGISTRY_LISTENER: RegistryListener = RegistryListener {
    global: registry_global,
    global_remove: registry_remove,
};

pub(crate) static OUTPUT_LISTENER: OutputListener = OutputListener {
    geometry: output_geometry,
    mode: output_mode,
    done: output_done,
    scale: output_scale,
    name: output_name,
    description: output_description,
};
