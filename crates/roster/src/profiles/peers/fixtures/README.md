# Peer connection fixtures

The [owner API contract](peer-connections.md) defines the direction, review and receipt semantics.

| Fixture | Coverage |
| --- | --- |
| [peer-overview.json](peer-overview.json) | Local identity, outstanding and answered invitations, gates and badge |
| [peer-invitation-accepted.json](peer-invitation-accepted.json) | Accepted invitation and generation |
| [peer-history.json](peer-history.json) | Newest history page and receipt evidence |
| [peer-history-older.json](peer-history-older.json) | Older history and end cursor |
| [peer-history-events.json](peer-history-events.json) | One whole generation with its connection events and a revised draft |
| [peer-revoked-message.json](peer-revoked-message.json) | Outgoing draft revoked before dispatch |
| [peer-reviews.json](peer-reviews.json) | Incoming and outgoing messages awaiting local review |
| [peer-actions.json](peer-actions.json) | Owner decisions and their outcomes |
| [peer-disconnect.json](peer-disconnect.json) | Local revocation awaiting peer confirmation |
| [peer-disconnect-refused.json](peer-disconnect-refused.json) | Local revocation the relay refused for good |
| [stream-peer-connections-changed.json](stream-peer-connections-changed.json) | Content-free refresh event |
