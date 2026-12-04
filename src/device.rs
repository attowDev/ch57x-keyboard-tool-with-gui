//! USB device discovery and high-level operations (upload, LED) shared by
//! the command-line tool and the GUI.

use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, ensure};
use indoc::indoc;
use itertools::Itertools as _;
use log::debug;
use rusb::{Context, Device, DeviceDescriptor, DeviceHandle, TransferType, UsbContext as _};

use crate::config::{Config, DeviceInfo, FlatLayer, KeyboardModel};
use crate::keyboard::{Key, Keyboard, KnobAction, Macro, k884x, k8850_4x4, k8890};
use crate::options::DevelOptions;

/// Validates and renders the config, finds the keyboard and writes all
/// bindings to it.
///
/// Returns a list of non-fatal notes (warnings) to show to the user.
pub fn upload(config: Config, devel_options: &DevelOptions) -> Result<Vec<String>> {
    let mut notes = Vec::new();

    let configured_model = config.model;
    let (buttons, knobs) = (config.rows * config.columns, config.knobs);
    let layers = config.render().context("render mapping config")?;

    let (handle, endpoint, model) = open_device(devel_options, configured_model)?;
    if configured_model.is_none() {
        notes.push(format!(
            "⚠️ Configuration file does not specify `model`. This field will be required in a future version. Add `model: {model}`."
        ));
    }
    let keyboard = create_driver(model, buttons, knobs)?;
    let packets = render_packets(keyboard.as_ref(), &layers)?;

    // Send all accumulated data to device
    let output: Vec<u8> = packets.into_iter().flat_map(|p| p.bytes).collect();
    send_to_device(&handle, endpoint, &output)?;

    notes.push(format!("Uploaded {} layer(s) to {model} keyboard.", layers.len()));
    Ok(notes)
}

/// Bytes sent to the keyboard for one binding.
#[derive(Debug, Clone)]
pub struct PacketGroup {
    /// E.g. "layer 1 · button 3 · ctrl-a". Button/knob indices are
    /// physical (orientation already applied), 0-based.
    pub title: String,
    /// Concatenated 64-byte messages.
    pub bytes: Vec<u8>,
}

/// Renders everything `upload` would send, without any USB access.
/// Useful to inspect and debug the protocol.
pub fn dry_run(config: Config, model: KeyboardModel) -> Result<Vec<PacketGroup>> {
    let (buttons, knobs) = (config.rows * config.columns, config.knobs);
    let layers = config.render().context("render mapping config")?;
    let keyboard = create_driver(model, buttons, knobs)?;
    render_packets(keyboard.as_ref(), &layers)
}

fn render_packets(keyboard: &dyn Keyboard, layers: &[FlatLayer]) -> Result<Vec<PacketGroup>> {
    let mut groups = Vec::new();
    let mut bind = |layer_idx: usize, key: Key, macro_: &Macro| -> Result<()> {
        let mut bytes = Vec::new();
        keyboard
            .bind_key(layer_idx as u8, key, macro_, &mut bytes)
            .with_context(|| format!("bind layer {} {key}", layer_idx + 1))?;
        groups.push(PacketGroup { title: format!("layer {} · {key} · {macro_}", layer_idx + 1), bytes });
        Ok(())
    };

    for (layer_idx, layer) in layers.iter().enumerate() {
        for (button_idx, macro_) in layer.buttons.iter().enumerate() {
            if let Some(macro_) = macro_ {
                bind(layer_idx, Key::Button(button_idx as u8), macro_)?;
            }
        }

        for (knob_idx, knob) in layer.knobs.iter().enumerate() {
            let knob_idx = knob_idx as u8;
            if let Some(macro_) = &knob.ccw {
                bind(layer_idx, Key::Knob(knob_idx, KnobAction::RotateCCW), macro_)?;
            }
            if let Some(macro_) = &knob.press {
                bind(layer_idx, Key::Knob(knob_idx, KnobAction::Press), macro_)?;
            }
            if let Some(macro_) = &knob.cw {
                bind(layer_idx, Key::Knob(knob_idx, KnobAction::RotateCW), macro_)?;
            }
        }
    }
    Ok(groups)
}

/// Sends LED command to the keyboard.
///
/// `args` are model-specific arguments, without leading command name,
/// e.g. `["0", "backlight cyan"]` for `ch57x-1` or `["1"]` for `ch57x-2`.
pub fn set_led(model: Option<KeyboardModel>, mut args: Vec<String>, devel_options: &DevelOptions) -> Result<()> {
    let (handle, endpoint, model) = open_device(devel_options, model)?;
    // TODO: fix this dirty hack
    let mut keyboard = create_driver(model, 0, 0)?;
    let mut output = Vec::new();

    args.insert(0, "led".to_string());
    keyboard.set_led(&args, &mut output)?;
    send_to_device(&handle, endpoint, &output)?;
    Ok(())
}

/// Validates LED arguments without touching any USB device.
/// Returns number of bytes which would be sent.
pub fn test_led(model: KeyboardModel, mut args: Vec<String>) -> Result<usize> {
    let mut keyboard = create_driver(model, 0, 0)?;
    let mut output = Vec::new();
    args.insert(0, "test-led".to_string());
    keyboard.set_led(&args, &mut output)?;
    Ok(output.len())
}

/// Short description of a compatible device found on the bus.
#[derive(Debug, Clone)]
pub struct FoundDevice {
    pub bus: u8,
    pub address: u8,
    pub vendor_id: u16,
    pub product_id: u16,
    pub models: Vec<KeyboardModel>,
}

/// Lists all connected devices whose VID:PID match one of the supported
/// keyboards. Does not open them.
pub fn list_compatible_devices() -> Result<Vec<FoundDevice>> {
    let usb_context = new_usb_context()?;
    let mut found = Vec::new();
    for device in usb_context.devices().context("get USB device list")?.iter() {
        let desc = device.device_descriptor().context("get USB device info")?;
        let models = KeyboardModel::from_vid_pid(desc.vendor_id(), desc.product_id());
        if models.is_empty() {
            continue;
        }
        found.push(FoundDevice {
            bus: device.bus_number(),
            address: device.address(),
            vendor_id: desc.vendor_id(),
            product_id: desc.product_id(),
            models: models.into_iter().map(|info| info.model).collect(),
        });
    }
    Ok(found)
}

fn new_usb_context() -> Result<Context> {
    let options = vec![
        #[cfg(windows)] rusb::UsbOption::use_usbdk(),
    ];
    Ok(rusb::Context::with_options(&options)?)
}

pub(crate) fn find_interface_and_endpoint(
    device: &Device<Context>,
    interface_num: Option<u8>,
    endpoint_addr: u8,
) -> Result<(u8, u8)> {
    let conf_desc = device
        .config_descriptor(0)
        .context("get config #0 descriptor")?;

    // Get the numbers of interfaces to explore
    let interface_nums = match interface_num {
        Some(iface_num) => vec![iface_num],
        None => conf_desc.interfaces().map(|iface| iface.number()).collect(),
    };

    for iface_num in interface_nums {
        debug!("Probing interface {iface_num}");

        // Look for an interface with the given number
        let intf = conf_desc
            .interfaces()
            .find(|iface| iface_num == iface.number())
            .ok_or_else(|| {
                anyhow!(
                    "interface #{} not found, interface numbers:\n{:#?}",
                    iface_num,
                    conf_desc.interfaces().map(|i| i.number()).format(", ")
                )
            })?;

        // Check that it's a HID device
        let intf_desc = intf.descriptors().exactly_one().map_err(|_| {
            anyhow!(
                "only one interface descriptor is expected, got:\n{:#?}",
                intf.descriptors().format("\n")
            )
        })?;

        // Look for suitable endpoints
        if let Some(endpt_desc) = intf_desc.endpoint_descriptors().find(|ep| {
            ep.transfer_type() == TransferType::Interrupt && ep.address() == endpoint_addr
        }) {
            debug!("Found endpoint {endpt_desc:?}");
            if intf_desc.class_code() == 0x03
                && intf_desc.sub_class_code() == 0x00
                && intf_desc.protocol_code() == 0x00
            {
                return Ok((iface_num, endpt_desc.address()));
            } else {
                debug!("unexpected interface parameters: {:#?}", intf_desc);
            }
        }
    }

    Err(anyhow!("No valid interface/endpoint combination found!"))
}

pub fn send_to_device(handle: &DeviceHandle<Context>, endpoint: u8, output: &[u8]) -> Result<()> {
    const DEFAULT_TIMEOUT: Duration = Duration::from_millis(100);

    // Process output buffer in 64-byte chunks
    for chunk in output.chunks(64) {
        debug!("send: {:02x?}", chunk);
        let written = handle.write_interrupt(endpoint, chunk, DEFAULT_TIMEOUT)?;
        ensure!(written == chunk.len(), "not all data written");
    }
    Ok(())
}

pub fn open_device(
    devel_options: &DevelOptions,
    configured_model: Option<KeyboardModel>,
) -> Result<(DeviceHandle<Context>, u8, KeyboardModel)> {
    // Find USB device based on the configured model or product id
    let (device, desc, info) = find_device(devel_options, configured_model).context("find USB device")?;

    ensure!(
        desc.num_configurations() == 1,
        "only one device configuration is expected"
    );

    // Find correct endpoint
    let (intf_num, endpt_addr) = find_interface_and_endpoint(
        &device,
        devel_options.interface_number,
        devel_options.endpoint_address.unwrap_or(info.preferred_endpoint),
    )?;

    // Open device.
    let mut handle = device.open().context("open USB device")?;
    let _ = handle.set_auto_detach_kernel_driver(true);
    handle
        .claim_interface(intf_num)
        .context("claim interface")?;

    // Initialize device.
    send_to_device(&handle, endpt_addr, &[0u8; 64])?;

    Ok((handle, endpt_addr, info.model))
}

pub fn create_driver(model: KeyboardModel, buttons: u8, knobs: u8) -> Result<Box<dyn Keyboard>> {
    let keyboard: Box<dyn Keyboard> = match model {
        KeyboardModel::Ch57x_1 => {
            Box::new(k884x::Keyboard884x::new(buttons, knobs)?)
        }
        KeyboardModel::Ch57x_2 => {
            Box::new(k8890::Keyboard8890::new())
        }
        KeyboardModel::Ch57x_3 => {
            Box::new(k8850_4x4::Keyboard8850_4x4::new())
        }
    };
    Ok(keyboard)
}

pub(crate) fn find_device(
    devel_options: &DevelOptions,
    configured_model: Option<KeyboardModel>,
) -> Result<(Device<Context>, DeviceDescriptor, DeviceInfo)> {
    let usb_context = new_usb_context()?;

    let mut found = vec![];
    for device in usb_context.devices().context("get USB device list")?.iter() {
        let desc = device.device_descriptor().context("get USB device info")?;
        debug!(
            "Bus {:03} Device {:03} ID {:04x}:{:04x}",
            device.bus_number(),
            device.address(),
            desc.vendor_id(),
            desc.product_id()
        );

        let device_address = (device.bus_number(), device.address());
        if let Some(address) = devel_options.address && device_address != address {
            continue;
        }

        if let Some(vid) = devel_options.vendor_id {
            if desc.vendor_id() != vid {
                continue;
            }
        }

        if let Some(pid) = devel_options.product_id {
            if desc.product_id() != pid {
                continue;
            }
        }

        let models = if let Some(model) = configured_model {
            let supported_pairs = model.supported_vid_pid();
            let device_vid = desc.vendor_id();
            let device_pid = desc.product_id();

            let supported = match (devel_options.vendor_id, devel_options.product_id) {
                (Some(_), Some(_)) => {
                    true
                },
                (Some(_), None) => {
                    // Vendor ID is specified by user, accept it, but check that Product ID is among
                    // supported by this model.
                    supported_pairs.iter().any(|(_, pid)| *pid == device_pid)
                },
                (None, Some(_)) => {
                    // Product ID is specified by user, accept it, but check that Vendor ID is among
                    // supported by this model.
                    supported_pairs.iter().any(|(vid, _)| *vid == device_vid)
                }
                (None, None) => {
                    supported_pairs.contains(&(device_vid, device_pid))
                }
            };

            if !supported {
                continue;
            }

            vec![model.device_info(device_vid, device_pid).ok_or_else(|| anyhow!(
                "No known preferred endpoint for device {:04x}:{:04x}. \
                 Use --endpoint-address to specify it.",
                device_vid,
                device_pid
            ))?]
        } else {
            let models = KeyboardModel::from_vid_pid(desc.vendor_id(), desc.product_id());
            if models.is_empty() {
                continue;
            }
            models
        };

        found.push((device, desc, models));
    }

    match found.len() {
        0 => Err(anyhow!(
            "CH57x keyboard device not found. Use --vendor-id and/or --product-id to override."
        )),
        1 => {
            let (device, desc, models) = found.pop().unwrap();
            if models.len() == 1 {
                return Ok((device, desc, models[0]));
            }

            Err(anyhow!(indoc! {"
                Found device, but there are several different models which can use such product ID.
                You need to select model and:
                * write it to configuration file ('model' field) for 'upload' command
                * or provide `--model` argument for 'led' command
                Possible values inferred from product ID: {}
                If you are not sure which model to use, just try each and find one which works.
            "}, models.iter().map(|info| format!("{}", info.model)).join("\n")))
        }
        _ => {
            Err(anyhow!(indoc! {"
                Several compatible devices are found.
                Unfortunately, this model of keyboard doesn't have serial number.
                So specify USB address using --address option.

                Addresses:
                {}
            "}, found.iter()
                     .map(|(device, _, _)| format!("{}:{}", device.bus_number(), device.address()))
                     .join("\n")))
        }
    }
}
