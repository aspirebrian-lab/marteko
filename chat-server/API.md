# Chat API

The backend for the chat app. Start it with:

```
cargo run -p chat-server
```

It listens on `http://localhost:8080`. All data is JSON. Everything is saved in
`chat-server/data/chat.json`; delete that file to start over with the example data.

The types below exist in Rust too, in the `chat-shared` crate, with
`to_json` / `from_json` already written. Your app can use them.

## Types

```jsonc
// Channel
{ "id": 1, "name": "general", "topic": "Say hi. Be kind." }

// Message. sent_at = milliseconds since 1 January 1970, UTC
{ "id": 7, "channel_id": 1, "author": "Mira", "text": "Hello!", "sent_at": 1796485018072 }

// Error (status 400, 404 or 409)
{ "error": "A message cannot be empty" }
```

## Endpoints

| Method | Path | Body | Answer |
| --- | --- | --- | --- |
| GET | `/api/channels` | | `[Channel]` |
| POST | `/api/channels` | `{ "name": "design", "topic": "optional" }` | `201` + the new `Channel` |
| GET | `/api/channels/{id}/messages` | | `{ "messages": [Message], "has_more": bool }`, the newest 50, oldest first |
| GET | `/api/channels/{id}/messages?before={message_id}` | | the 50 messages before that one |
| POST | `/api/channels/{id}/messages` | `{ "author": "Brian", "text": "Hi!" }` | `201` + the new `Message` |
| GET | `/api/initial` | | `{ "channels": [...], "messages": [...], "has_more": [channel ids] }`: everything for a first screen in one request |
| GET | `/api/events` | | a live stream (Server-Sent Events), see below |
| GET | `/api/health` | | `{ "ok": true }` |

## Rules

- Channel names: 2 to 24 characters, lowercase letters, digits and dashes.
  Spaces become dashes, capitals become lowercase. Names are unique (`409` otherwise).
- Authors: 1 to 32 characters. Messages: 1 to 2000 characters. Both are trimmed.

## Live events

`GET /api/events` stays open and sends one line per event:

```
data: {"type":"message","message":{...Message...}}

data: {"type":"channel","channel":{...Channel...}}
```

Everyone gets every event, including the person who sent the message. In
`chat-shared` this is `ServerEvent::from_json_str(&data)`.

## Try it

```powershell
curl http://localhost:8080/api/channels
curl -X POST -d '{\"author\":\"Brian\",\"text\":\"Hi\"}' http://localhost:8080/api/channels/1/messages
```
