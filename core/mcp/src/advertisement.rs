use std::time::Duration;

use mdns_sd::{ServiceDaemon, ServiceInfo, UnregisterStatus};

pub const SERVICE_TYPE: &str = "_hue-lights-mcp._tcp.local.";
pub const INSTANCE_NAME: &str = "Hue Lights MCP";
pub const PATH_TXT_KEY: &str = "path";
pub const PATH_TXT_VALUE: &str = "/mcp";
pub const VERSION_TXT_KEY: &str = "v";
pub const VERSION_TXT_VALUE: &str = "1";

const SERVICE_HOSTNAME: &str = "hue-lights-mcp.local.";
const SERVICE_ADDRESS: &str = "127.0.0.1";
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceRecord {
    service_type: String,
    instance: String,
    port: u16,
    txt: Vec<(String, String)>,
}

impl ServiceRecord {
    pub fn new(port: u16) -> Self {
        Self {
            service_type: SERVICE_TYPE.to_owned(),
            instance: INSTANCE_NAME.to_owned(),
            port,
            txt: vec![
                (PATH_TXT_KEY.to_owned(), PATH_TXT_VALUE.to_owned()),
                (VERSION_TXT_KEY.to_owned(), VERSION_TXT_VALUE.to_owned()),
            ],
        }
    }

    pub fn service_type(&self) -> &str {
        &self.service_type
    }

    pub fn instance(&self) -> &str {
        &self.instance
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn txt(&self) -> &[(String, String)] {
        &self.txt
    }
}

pub trait Advertisement: Send {
    fn unregister(&mut self) -> Result<(), String>;
}

pub trait Advertiser: Send + Sync {
    fn advertise(&self, record: &ServiceRecord) -> Result<Box<dyn Advertisement>, String>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MdnsAdvertiser;

fn service_info(record: &ServiceRecord) -> Result<ServiceInfo, String> {
    let properties: Vec<(&str, &str)> = record
        .txt()
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    ServiceInfo::new(
        record.service_type(),
        record.instance(),
        SERVICE_HOSTNAME,
        SERVICE_ADDRESS,
        record.port(),
        &properties[..],
    )
    .map_err(|error| format!("invalid mDNS service record: {error}"))
}

fn shutdown_daemon(daemon: ServiceDaemon) -> Result<(), String> {
    match daemon.shutdown() {
        Ok(receiver) => match receiver.recv_timeout(SHUTDOWN_TIMEOUT) {
            Ok(_) => Ok(()),
            Err(error) => Err(format!("mDNS shutdown did not finish: {error}")),
        },
        Err(error) => Err(format!("mDNS shutdown failed: {error}")),
    }
}

struct MdnsAdvertisement {
    daemon: Option<ServiceDaemon>,
    fullname: String,
}

impl MdnsAdvertisement {
    fn stop(&mut self) -> Result<(), String> {
        let Some(daemon) = self.daemon.take() else {
            return Ok(());
        };
        let unregister_result = match daemon.unregister(&self.fullname) {
            Ok(receiver) => match receiver.recv_timeout(SHUTDOWN_TIMEOUT) {
                Ok(UnregisterStatus::OK) => Ok(()),
                Ok(UnregisterStatus::NotFound) => {
                    Err(format!("mDNS service {} was not registered", self.fullname))
                }
                Err(error) => Err(format!(
                    "mDNS unregister for {} did not finish: {error}",
                    self.fullname
                )),
            },
            Err(error) => Err(format!("mDNS unregister failed: {error}")),
        };
        let shutdown_result = shutdown_daemon(daemon);
        unregister_result.and(shutdown_result)
    }
}

impl Advertisement for MdnsAdvertisement {
    fn unregister(&mut self) -> Result<(), String> {
        self.stop()
    }
}

impl Drop for MdnsAdvertisement {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

impl Advertiser for MdnsAdvertiser {
    fn advertise(&self, record: &ServiceRecord) -> Result<Box<dyn Advertisement>, String> {
        let daemon = ServiceDaemon::new().map_err(|error| format!("mDNS daemon failed: {error}"))?;
        let info = match service_info(record) {
            Ok(info) => info,
            Err(error) => {
                let _ = shutdown_daemon(daemon);
                return Err(error);
            }
        };
        let fullname = info.get_fullname().to_owned();
        if let Err(error) = daemon.register(info) {
            let _ = shutdown_daemon(daemon);
            return Err(format!("mDNS registration failed for {fullname}: {error}"));
        }
        Ok(Box::new(MdnsAdvertisement {
            daemon: Some(daemon),
            fullname,
        }))
    }
}
