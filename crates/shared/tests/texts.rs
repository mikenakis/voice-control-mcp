//! [Claude] Checks the texts that voice Claude sees against those of the TypeScript version, for the sample
//! [Claude] configuration.
//! [Claude] The Claude app resets the "always allow" permission of the tools of a connector whenever their definition
//! [Claude] changes, so the definitions of the tools and the instructions of the server must stay exactly as they were;
//! [Claude] the listing of the actions may change, and then the file is updated along with it.

use serde_json::Value;
use voice_control_shared::Config;
use voice_control_shared::protocol::{action_listing, server_instructions, server_title, tools};

#[test]
fn the_texts_are_those_of_the_typescript_version() {
    let expected: Value = serde_json::from_str(include_str!("texts-for-the-sample-configuration.json")).unwrap();
    let c = Config::parse(Some(include_str!("../sample-config.json")), "sample").unwrap();
    assert_eq!(server_instructions(&c), expected["instructions"].as_str().unwrap());
    assert_eq!(server_title(&c), expected["title"].as_str().unwrap());
    // [Claude] Compare the tools as JSON text, because the order of the keys is part of what the client sees.
    assert_eq!(serde_json::to_string(&tools()).unwrap(), serde_json::to_string(&expected["tools"]).unwrap());
    assert_eq!(action_listing(&c), expected["listing"].as_str().unwrap());
}
