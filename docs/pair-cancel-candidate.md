# Pairing recovery

When pairing is stuck after hello and the original Control cannot be reached,
first try `reposuite pair --cancel`. If cancellation cannot be confirmed, run
`reposuite pair --reset`, then start a fresh pairing with `reposuite pair` or
`reposuite pair --invite`. No files need to be deleted. The gateway service
must be running. If it is still processing hello or saving its result, wait
and retry; reset refuses to race that operation and never removes a durable
credential. Reset abandons the gateway's current pending attempt and the CLI's
saved receipt, even if they disagree or the receipt is malformed. It can
therefore abandon a different pending attempt started by another local client.
Stop other pairing clients before resetting. Ordinary cancellation remains
attempt-specific and refuses a stale receipt. If reset reports an error, do
not start another pairing; resolve the error and retry reset.

Reset abandons the local attempt only. It does not prove whether the old
registration committed, cancel it on Control, or recover a lost credential.
The old registration may still exist: check and manage it in the original
Control when available. A new pairing may require a different gateway key if
the old registration consumed the requested key. Reset does not confirm an
ambiguous registration or authorize a new one; the fresh pairing must complete
normally. A repeated reset after a completed reset is safe.

The release must build with gateway revision
`698a078ce94b9b09cd2cdb25e9edaea41ca9f71e`, selected via `GATEWAY_SHA`
and checked out in the release build's
`../reposuite-gateway` tree. Relay selection and release verification remain
separate.
