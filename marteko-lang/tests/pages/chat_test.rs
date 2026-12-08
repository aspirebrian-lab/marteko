use marteko::testing::{last_request, mount_test, push_stream_message, respond_to};

#[test]
fn chat_page() {
    let app = mount_test(page::__marteko_app);
    assert_eq!(app.text_of("h1"), "Chat");
    app.click("button[data-variant=primary]");
    app.click("button[data-variant=primary]");
    assert_eq!(app.text_of("p"), "Clicked 2 times");

    respond_to("/api/channels", 200, r#"[{"id":1,"name":"general","topic":"hi"},{"id":2,"name":"rust","topic":"x"}]"#);
    respond_to("/api/channels/1/messages", 200, r#"[{"id":7,"channel_id":1,"author":"Mira","text":"Hello!","sent_at":1}]"#);
    assert_eq!(app.count(".channels li"), 2);
    assert!(app.text().contains("MiraHello!"), "{}", app.html());

    // The open channel is marked, and clicking another one moves the mark.
    assert!(app.has_class(".channels li[data-name=general]", "active"));
    assert!(!app.has_class(".channels li[data-name=rust]", "active"));
    // Clicking a channel loads its messages.
    app.click(".channels li[data-name=rust]");
    assert!(app.has_class(".channels li[data-name=rust]", "active"));
    assert!(!app.has_class(".channels li[data-name=general]", "active"));
    respond_to("/api/channels/2/messages", 200, "[]");
    assert!(app.text().contains("No messages yet"), "{}", app.html());

    // Sending: the button is disabled while the draft is empty.
    assert!(app.attr("button[type=submit]", "disabled").is_some());
    app.input("input", "Hi there");
    app.submit("form");
    let sent = last_request().unwrap();
    assert!(sent.url.contains("/api/channels/2/messages"), "{sent:?}");
    assert_eq!(sent.body.as_deref(), Some(r#"{"author":"Brian","text":"Hi there"}"#));
    respond_to("/api/channels/2/messages", 201, r#"{"id":8}"#);
    // It worked: the draft is empty and the messages load again.
    assert_eq!(app.prop("input", "value").as_deref(), Some(""));
    respond_to("/api/channels/2/messages", 200, r#"[{"id":8,"channel_id":2,"author":"Brian","text":"Hi there"}]"#);
    assert!(app.text().contains("BrianHi there"), "{}", app.html());

    // A failure shows the server's message.
    app.input("input", "x");
    app.submit("form");
    respond_to("/api/channels/2/messages", 400, r#"{"error":"A message cannot be empty"}"#);
    assert_eq!(app.text_of(".problem"), "A message cannot be empty");

    // Live: a message for the open channel appears; one for another channel does not.
    push_stream_message("/api/events", r#"{"type":"message","message":{"id":9,"channel_id":2,"author":"Mira","text":"Live!"}}"#);
    assert!(app.text().contains("MiraLive!"), "{}", app.html());
    push_stream_message("/api/events", r#"{"type":"message","message":{"id":10,"channel_id":1,"author":"Tomas","text":"Elsewhere"}}"#);
    assert!(!app.text().contains("Elsewhere"), "{}", app.html());
    // A new channel appears in the list, without a "message" field in the event.
    push_stream_message("/api/events", r#"{"type":"channel","channel":{"id":3,"name":"design","topic":""}}"#);
    assert_eq!(app.count(".channels li"), 3);
    push_stream_message("/api/events", r#"{"type":"renamed","channel":{"id":3,"name":"art","topic":""}}"#);
    assert_eq!((app.count(".channels li"), app.count(".channels li[data-name=art]")), (3, 1), "{}", app.html());
    // Many at once.
    push_stream_message("/api/events", r#"{"type":"louder"}"#);
    assert_eq!((app.count(".channels li[data-name='rust!']"), app.count(".channels li[data-name='art!']"), app.count(".channels li[data-name=general]")), (1, 1, 1), "{}", app.html());
    push_stream_message("/api/events", r#"{"type":"gone"}"#);
    assert_eq!((app.count(".channels li"), app.count(".channels li[data-name='rust!']")), (2, 1), "{}", app.html());
    // Something that is not a ServerEvent is ignored, with a warning in the console.
    push_stream_message("/api/events", "not json");
    assert!(marteko::testing::logs().iter().any(|l| l.contains("not a ServerEvent")), "{:?}", marteko::testing::logs());
}
