use std::time::{Duration, Instant};

use hue_mcp::{
    Advertiser, INSTANCE_NAME, MdnsAdvertiser, PATH_TXT_KEY, PATH_TXT_VALUE, SERVICE_TYPE,
    ServiceRecord, VERSION_TXT_KEY, VERSION_TXT_VALUE,
};
use mdns_sd::{ServiceDaemon, ServiceEvent};

#[test]
fn service_record_uses_settled_identity_and_metadata() {
    let record = ServiceRecord::new(43210);
    assert_eq!(record.service_type(), SERVICE_TYPE);
    assert_eq!(record.service_type(), "_hue-lights-mcp._tcp.local.");
    assert_eq!(record.instance(), INSTANCE_NAME);
    assert_eq!(record.instance(), "Hue Lights MCP");
    assert_eq!(record.port(), 43210);
    assert_eq!(
        record.txt(),
        [
            (PATH_TXT_KEY.to_owned(), PATH_TXT_VALUE.to_owned()),
            (VERSION_TXT_KEY.to_owned(), VERSION_TXT_VALUE.to_owned()),
        ]
    );
    assert_eq!(record.txt().len(), 2);
}

#[test]
fn live_mdns_advertisement_and_unregistration_are_opt_in() {
    if std::env::var("HUE_MCP_LIVE_MDNS").ok().as_deref() != Some("1") {
        return;
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback listener");
    let port = listener
        .local_addr()
        .expect("loopback address")
        .port();
    let record = ServiceRecord::new(port);
    let mut advertisement = MdnsAdvertiser
        .advertise(&record)
        .expect("advertise mDNS service");
    let browser = ServiceDaemon::new().expect("browser daemon");
    let receiver = browser.browse(SERVICE_TYPE).expect("browse service type");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut found = false;
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match receiver.recv_timeout(remaining) {
            Ok(ServiceEvent::ServiceResolved(info)) => {
                let properties = info.get_properties();
                if info.get_port() == port
                    && info.get_fullname().ends_with(SERVICE_TYPE)
                    && properties.get_property_val_str(PATH_TXT_KEY) == Some(PATH_TXT_VALUE)
                    && properties.get_property_val_str(VERSION_TXT_KEY) == Some(VERSION_TXT_VALUE)
                {
                    found = true;
                    break;
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = browser.stop_browse(SERVICE_TYPE);
    if let Ok(shutdown) = browser.shutdown() {
        let _ = shutdown.recv_timeout(Duration::from_secs(2));
    }
    assert!(found, "advertised mDNS service was not resolved");
    advertisement
        .unregister()
        .expect("unregister mDNS service");
    drop(listener);
}
