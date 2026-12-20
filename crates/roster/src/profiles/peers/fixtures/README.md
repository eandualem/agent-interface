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
| [peer-connection-relay-forgot.json](peer-connection-relay-forgot.json) | Connection that ended because the relay forgot it |
| [stream-peer-connections-changed.json](stream-peer-connections-changed.json) | Content-free refresh event |
| [peer-overview-relay-identity-limit.json](peer-overview-relay-identity-limit.json) | Relay refusing a profile over its account's identity limit; waiting shares in the badge |
| [peer-overview-relay-licence-required.json](peer-overview-relay-licence-required.json) | Relay needing a Pro licence from this machine |
| [peer-overview-relay-licence-revoked.json](peer-overview-relay-licence-revoked.json) | Relay refusing a profile whose licence account was revoked |
| [peer-overview-relay-unreachable.json](peer-overview-relay-unreachable.json) | No relay answered the home's last request, and a pending request retries as `unreachable` |
| [peer-overview-relay-refused.json](peer-overview-relay-refused.json) | The relay answers and refuses the home's requests, with its refusal code in `relay.code` and on the pending request's delivery |
| [peer-shares.json](peer-shares.json) | Newest shares page with every state and reason in both directions |
| [peer-reviews-shares.json](peer-reviews-shares.json) | Review queue carrying waiting shares beside messages |
| [peer-share-document.json](peer-share-document.json) | Kept incoming Document with its HTML |
| [peer-share-sheet.json](peer-share-sheet.json) | Kept incoming Sheet with its values |
| [peer-share-dropped.json](peer-share-dropped.json) | Kept share whose home no longer holds its content |
| [peer-share-actions.json](peer-share-actions.json) | Sharing a Document or Sheet, keeping and declining, and each refusal |
| [peer-share-flows.json](peer-share-flows.json) | Stream frames and share records through sent and kept, declined, refused, lapsed and disconnected |
| [peer-shares-kept-as.json](peer-shares-kept-as.json) | Kept shares naming the Document and the Sheet each became |
| [peer-share-keep-as.json](peer-share-keep-as.json) | Keeping a share as a Document or a Sheet, a repeat, and each refusal |
| [document-origin.json](document-origin.json) | A Document kept from a share, with its origin |
| [documents-origin.json](documents-origin.json) | The Documents list carrying a kept Document's origin |
| [sheet-origin.json](sheet-origin.json) | A Sheet kept from a share, with its origin and no peer name |
| [sheets-origin.json](sheets-origin.json) | The Sheets list carrying a kept Sheet's origin |

The contract is copied as it is and links two fixtures that stay in Agent
Interface Core: `peer-orchestrator-connections.json` and `sheet-create.json`.
