//! Handtest an der Hardware mit dem Code der App.
//! `cycle` schaltet einen Monitor ab und nach 5 Sekunden wieder ein.
//! `usb` liest nur den Eingang per USB, ohne DDC/CI.
//! Aufruf: `hw list`, `hw usb <id>`, `hw cycle <id>` oder `hw <brightness|contrast|volume|input> <id> <wert>`.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let folder = std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA");
    let folder = std::path::Path::new(&folder).join("io.github.diddlik.monitor-switch");
    let core = monitor_switch_lib::system_core(&folder);
    let service = &core.monitors;
    let number = |text: &str| text.parse::<u16>().expect("number");
    let result = match args[..] {
        ["list"] => core
            .read_monitors()
            .map(|m| serde_json::to_string(&m).expect("json")),
        ["usb", id] => Ok(format!("{:?}", service.read_input_usb(id))),
        ["cycle", id] => core.set_desktop_active(id, false).and_then(|()| {
            let detached = core.read_monitors();
            std::thread::sleep(std::time::Duration::from_secs(5));
            core.set_desktop_active(id, true)?;
            detached.map(|m| serde_json::to_string(&m).expect("json"))
        }),
        ["brightness", id, v] => service.set_brightness(id, number(v)).map(|v| v.to_string()),
        ["contrast", id, v] => service.set_contrast(id, number(v)).map(|v| v.to_string()),
        ["volume", id, v] => service.set_volume(id, number(v)).map(|v| v.to_string()),
        ["input", id, v] => service
            .set_input(id, u8::try_from(number(v)).expect("input code"))
            .map(|i| format!("{} {}", i.code, i.name)),
        _ => panic!("usage: hw list | hw <field> <id> <value>"),
    };
    match result {
        Ok(text) => println!("{text}"),
        Err(error) => {
            println!("ERROR {}: {error}", error.code());
            std::process::exit(1);
        }
    }
}
