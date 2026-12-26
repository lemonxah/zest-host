use std::ffi::c_char;
use std::ptr::null;

use clap_sys::factory::preset_discovery::*;
use clap_sys::universal_plugin_id::clap_universal_plugin_id;
use clap_sys::version::CLAP_VERSION;

use super::*;

const KEY: &str = "program:";

struct Found {
    plugin: String,
    now: Option<(u8, String)>,
    list: Vec<(u8, String)>,
}

fn read(text: *const c_char) -> Option<String> {
    (!text.is_null()).then(|| unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned())
}

unsafe extern "C" fn location(
    indexer: *const clap_preset_discovery_indexer,
    location: *const clap_preset_discovery_location,
) -> bool {
    unsafe {
        if (*location).kind == CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN {
            *(*indexer).indexer_data.cast::<bool>() = true;
        }
    }
    true
}

unsafe extern "C" fn filetype(
    _: *const clap_preset_discovery_indexer,
    _: *const clap_preset_discovery_filetype,
) -> bool {
    true
}

unsafe extern "C" fn soundpack(
    _: *const clap_preset_discovery_indexer,
    _: *const clap_preset_discovery_soundpack,
) -> bool {
    true
}

unsafe extern "C" fn no_extension(_: *const clap_preset_discovery_indexer, _: *const c_char) -> *const c_void {
    null()
}

type Receiver = clap_preset_discovery_metadata_receiver;

unsafe extern "C" fn failed(_: *const Receiver, _: i32, message: *const c_char) {
    log::warn!("CLAP: presets could not be read: {}", read(message).unwrap_or_default());
}

unsafe extern "C" fn begin(receiver: *const Receiver, name: *const c_char, key: *const c_char) -> bool {
    let found = unsafe { &mut *(*receiver).receiver_data.cast::<Found>() };
    let program = read(key).and_then(|k| k.strip_prefix(KEY)?.parse().ok()).filter(|p| *p < 128);
    found.now = program.zip(read(name));
    true
}

unsafe extern "C" fn plugin(receiver: *const Receiver, id: *const clap_universal_plugin_id) {
    let found = unsafe { &mut *(*receiver).receiver_data.cast::<Found>() };
    if !id.is_null() && read(unsafe { (*id).id }).is_some_and(|id| id == found.plugin) {
        found.list.extend(found.now.take());
    }
}

unsafe extern "C" fn text(_: *const Receiver, _: *const c_char) {}

unsafe extern "C" fn flags(_: *const Receiver, _: u32) {}

unsafe extern "C" fn times(
    _: *const Receiver,
    _: clap_sys::timestamp::clap_timestamp,
    _: clap_sys::timestamp::clap_timestamp,
) {
}

unsafe extern "C" fn extra(_: *const Receiver, _: *const c_char, _: *const c_char) {}

unsafe fn presets(entry: *const clap_sys::entry::clap_plugin_entry, plugin_id: String) -> Option<Vec<(u8, String)>> {
    unsafe {
        let get_factory = (*entry).get_factory?;
        let ids = [CLAP_PRESET_DISCOVERY_FACTORY_ID, CLAP_PRESET_DISCOVERY_FACTORY_ID_COMPAT];
        let factory = ids.iter().map(|id| get_factory(id.as_ptr())).find(|f| !f.is_null())?;
        let factory = factory.cast::<clap_preset_discovery_factory>();
        let (count, describe, create) = ((*factory).count?, (*factory).get_descriptor?, (*factory).create?);
        let mut found = Found { plugin: plugin_id, now: None, list: Vec::new() };
        for index in 0..count(factory) {
            let descriptor = describe(factory, index);
            if descriptor.is_null() {
                continue;
            }
            let mut is_inside = false;
            let indexer = clap_preset_discovery_indexer {
                clap_version: CLAP_VERSION,
                name: c"zest-host".as_ptr(),
                vendor: c"".as_ptr(),
                url: c"".as_ptr(),
                version: c"1".as_ptr(),
                indexer_data: (&raw mut is_inside).cast(),
                declare_filetype: Some(filetype),
                declare_location: Some(location),
                declare_soundpack: Some(soundpack),
                get_extension: Some(no_extension),
            };
            let provider = create(factory, &indexer, (*descriptor).id);
            if provider.is_null() {
                continue;
            }
            let is_ready = (*provider).init.is_some_and(|init| init(provider));
            if let (true, true, Some(tell)) = (is_ready, is_inside, (*provider).get_metadata) {
                let receiver = Receiver {
                    receiver_data: (&raw mut found).cast(),
                    on_error: Some(failed),
                    begin_preset: Some(begin),
                    add_plugin_id: Some(plugin),
                    set_soundpack_id: Some(text),
                    set_flags: Some(flags),
                    add_creator: Some(text),
                    set_description: Some(text),
                    set_timestamps: Some(times),
                    add_feature: Some(text),
                    add_extra_info: Some(extra),
                };
                tell(provider, CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN, null(), &receiver);
            }
            if let Some(destroy) = (*provider).destroy {
                destroy(provider);
            }
        }
        found.list.sort_by_key(|p| p.0);
        found.list.dedup_by_key(|p| p.0);
        Some(found.list)
    }
}

impl ClapPluginInstance {
    pub fn programs(&self) -> Vec<(u8, String)> {
        unsafe {
            let descriptor = (*self.plugin).desc;
            if descriptor.is_null() {
                return Vec::new();
            }
            read((*descriptor).id).and_then(|id| presets(self.library.entry(), id)).unwrap_or_default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESCRIPTOR: clap_preset_discovery_provider_descriptor = clap_preset_discovery_provider_descriptor {
        clap_version: CLAP_VERSION,
        id: c"org.example.presets".as_ptr(),
        name: c"Presets".as_ptr(),
        vendor: c"".as_ptr(),
    };

    unsafe extern "C" fn one(_: *const clap_preset_discovery_factory) -> u32 {
        1
    }

    unsafe extern "C" fn describe(
        _: *const clap_preset_discovery_factory,
        _: u32,
    ) -> *const clap_preset_discovery_provider_descriptor {
        &DESCRIPTOR
    }

    unsafe extern "C" fn create(
        _: *const clap_preset_discovery_factory,
        indexer: *const clap_preset_discovery_indexer,
        _: *const c_char,
    ) -> *const clap_preset_discovery_provider {
        Box::into_raw(Box::new(clap_preset_discovery_provider {
            desc: &DESCRIPTOR,
            provider_data: indexer as *mut c_void,
            init: Some(init),
            destroy: Some(destroy),
            get_metadata: Some(tell),
            get_extension: None,
        }))
    }

    unsafe extern "C" fn init(provider: *const clap_preset_discovery_provider) -> bool {
        let inside = clap_preset_discovery_location {
            flags: 0,
            name: c"Own".as_ptr(),
            kind: CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN,
            location: null(),
        };
        unsafe {
            let indexer = (*provider).provider_data as *const clap_preset_discovery_indexer;
            (*indexer).declare_location.unwrap()(indexer, &inside)
        }
    }

    unsafe extern "C" fn destroy(provider: *const clap_preset_discovery_provider) {
        drop(unsafe { Box::from_raw(provider as *mut clap_preset_discovery_provider) });
    }

    unsafe extern "C" fn tell(
        _: *const clap_preset_discovery_provider,
        _: clap_preset_discovery_location_kind,
        _: *const c_char,
        to: *const Receiver,
    ) -> bool {
        let presets = [
            (c"Second", c"program:1", c"org.example.piano"),
            (c"First", c"program:0", c"org.example.piano"),
            (c"Of another plugin", c"program:2", c"org.example.organ"),
            (c"Without a program", c"warm", c"org.example.piano"),
            (c"Too high", c"program:128", c"org.example.piano"),
        ];
        for (name, key, id) in presets {
            let id = clap_universal_plugin_id { abi: c"clap".as_ptr(), id: id.as_ptr() };
            unsafe {
                assert!((*to).begin_preset.unwrap()(to, name.as_ptr(), key.as_ptr()));
                (*to).set_flags.unwrap()(to, 0);
                (*to).add_plugin_id.unwrap()(to, &id);
            }
        }
        true
    }

    const FACTORY: clap_preset_discovery_factory =
        clap_preset_discovery_factory { count: Some(one), get_descriptor: Some(describe), create: Some(create) };

    unsafe extern "C" fn factory(id: *const c_char) -> *const c_void {
        if unsafe { CStr::from_ptr(id) } == CLAP_PRESET_DISCOVERY_FACTORY_ID {
            (&FACTORY as *const clap_preset_discovery_factory).cast()
        } else {
            null()
        }
    }

    unsafe extern "C" fn no_factory(_: *const c_char) -> *const c_void {
        null()
    }

    #[test]
    fn presets_with_a_program_number_are_listed_for_their_plugin() {
        let entry = |get_factory| clap_sys::entry::clap_plugin_entry {
            clap_version: CLAP_VERSION,
            init: None,
            deinit: None,
            get_factory: Some(get_factory),
        };
        let list = unsafe { presets(&entry(factory), "org.example.piano".into()) };
        assert_eq!(list, Some(vec![(0, "First".to_string()), (1, "Second".to_string())]));
        assert_eq!(unsafe { presets(&entry(no_factory), "org.example.piano".into()) }, None);
    }
}
