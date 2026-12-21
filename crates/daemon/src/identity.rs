//! [Claude] Who this daemon is: the configuration of the owner (voice_control_shared::Config), read from the file
//! [Claude] config.json of the state folder or from the file that VOICE_CONTROL_CONFIG_FILE names, and the machine it
//! [Claude] runs on, from VOICE_CONTROL_MACHINE (default: the default machine of the configuration).
//! [Claude] The machine decides the letter of the job names (j1, m1) and how texts name the machine.

use std::sync::OnceLock;
use voice_control_shared::{Config, capital, machine_named};

pub struct Identity {
    pub config: Config,
    /// [Claude] The machine this daemon runs on, like "orion".
    pub machine: String,
    /// [Claude] The name of this machine in a sentence: "the desktop", "Vega".
    pub machine_name: String,
    /// [Claude] The name of this machine at the start of a sentence: "The desktop", "Vega".
    pub machine_subject: String,
    /// [Claude] The letter the names of the jobs of this machine start with.
    pub job_prefix: String,
}

impl Identity {
    /// [Claude] Returns the identity of `machine` (default: the default machine) in `config`.
    pub fn new(config: Config, machine: Option<&str>) -> Result<Identity, String> {
        let key = match machine.filter(|m| !m.is_empty()) {
            None => config.default_machine.clone(),
            Some(raw) => match machine_named(raw).filter(|m| config.machine(m).is_some()) {
                Some(m) => m,
                None => {
                    let keys: Vec<&str> = config.machine_keys().collect();
                    return Err(format!(
                        "VOICE_CONTROL_MACHINE is \"{raw}\", which is not one of the machines of the configuration: {}.",
                        keys.join(", ")
                    ));
                }
            },
        };
        let m = config.machine(&key).expect("checked above");
        let (machine_name, job_prefix) = (m.name.clone(), m.prefix.clone());
        Ok(Identity {
            machine_subject: capital(&machine_name),
            machine_name,
            job_prefix,
            machine: key,
            config,
        })
    }

    /// [Claude] Returns the identity that the environment gives: the configuration file and VOICE_CONTROL_MACHINE.
    pub fn from_environment() -> Result<Identity, String> {
        let file = crate::paths::config_file();
        let text = std::fs::read_to_string(&file).ok();
        let config = Config::parse(text.as_deref(), &file.to_string_lossy())?;
        Identity::new(config, std::env::var("VOICE_CONTROL_MACHINE").ok().as_deref())
    }

    /// [Claude] Returns the identity that the tests use: machine orion of the sample configuration, whose owner is Alex.
    pub fn sample() -> Identity {
        let config = Config::parse(
            Some(include_str!("../../shared/sample-config.json")),
            "sample-config.json",
        )
        .expect("the sample configuration is valid");
        Identity::new(config, None).expect("the default machine exists")
    }

    /// [Claude] Returns how texts name the owner: "Alex".
    pub fn user(&self) -> &str {
        &self.config.user
    }
}

static IDENTITY: OnceLock<Identity> = OnceLock::new();

/// [Claude] Puts `identity` in use; the program does this once, before anything asks for the identity.
pub fn install(identity: Identity) {
    let _ = IDENTITY.set(identity);
}

/// [Claude] Returns the identity in use: the one installed, else the one the environment gives (in tests, the sample).
pub fn identity() -> &'static Identity {
    IDENTITY.get_or_init(|| {
        if cfg!(test) {
            return Identity::sample();
        }
        Identity::from_environment().unwrap_or_else(|e| panic!("{e}"))
    })
}
