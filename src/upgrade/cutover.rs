use super::*;

const JOURNAL: &str = ".update-pending";

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Pending {
    pub slot: String,
    pub service: Service,
}

pub(super) fn pending(p: &Paths) -> io::Result<Option<Pending>> {
    match fs::read(p.root.join(JOURNAL)) {
        Ok(data) => Ok(Some(serde_json::from_slice(&data)?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn finish(p: &Paths) -> io::Result<()> {
    disarm(p)?;
    durable::remove(&p.root.join(JOURNAL))
}

// Called under the runtime lock, at boot and before further CLI mutations.
// Only the selector determines which side won. Replay itself is restartable.
pub fn recover(p: &Paths, boot: bool) -> io::Result<()> {
    let Some(tx) = pending(p)? else { return Ok(()) };
    if selector(&p.current)?.as_ref() == Some(&tx.slot) {
        confirm(p, &tx.slot)?;
    } else {
        tx.service.restore(p, boot)?;
    }
    finish(p)
}

impl Pending {
    pub(super) fn commit(
        &self,
        p: &Paths,
        staged: &mut Scratch,
        reader: &Source,
    ) -> io::Result<()> {
        // The boot hook runs the staged binary. Keep it on any ambiguous
        // outcome, including a visible rename followed by a failed dirsync.
        staged.committed = true;
        durable::write(&p.root.join(JOURNAL), &serde_json::to_vec(self)?)?;
        let tmp = p.root.join(format!(".current-{}", self.slot));
        let result = self
            .service
            .prepare(p, &staged.path)
            .and_then(|_| publish(p, &self.slot, &tmp, reader));
        if let Err(e) = result {
            let _ = fs::remove_file(tmp);
            if selector(&p.current)?.as_ref() == Some(&self.slot) {
                return Err(io::Error::other(format!(
                    "selector durability uncertain: {e}"
                )));
            }
            recover(p, false)
                .map_err(|err| io::Error::other(format!("{e}, RECOVERY FAILED: {err}")))?;
            staged.committed = false;
            return Err(io::Error::other(format!("{e}, previous runtime restored")));
        }
        finish(p)
    }

    pub(super) fn admit(&self, p: &Paths) -> io::Result<()> {
        self.service.start(p).map_err(|e| {
            io::Error::other(format!(
                "committed {}, public service needs attention: {e}",
                self.slot
            ))
        })?;
        durable::write(
            &p.versions.join(&self.slot).join("healthy"),
            self.slot.as_bytes(),
        )?;
        self.service.retire()
    }
}
