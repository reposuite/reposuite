# Pair cancellation candidate

The CLI changes in this tree require gateway commit
`ee947c1dd391e56e27c679fcea0d01b3f6c2dcda` for synchronized recovery.
Set `GATEWAY_SHA` to that commit when preparing and building a release, and
check out that exact gateway revision in the release build's
`../reposuite-gateway` tree. The release process separately selects and
verifies the relay revision; this candidate does not change it.

Cancellation can clear an unstarted local attempt when its original Control
is unavailable. Once hello has started, the registration outcome may be
uncertain; the gateway retains recovery state unless Control confirms the
cancellation. A consumed registration or an unavailable original Control may
require further reconciliation. No cloud state should be deleted merely to
clear local pairing state.
