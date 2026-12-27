# Release checklist

From 0.3.0 onward, follow the [staged release procedure](RELEASING.md).
Agents must never publish directly.

1. Review and record both SHA256 hashes. Recheck the exact approved tarballs without rebuilding.
2. Stage platform then entry with a **Read and write (stage only)** token.
3. Send both stage IDs to the owner for [manual approval](https://www.npmjs.com/staging).
4. The owner approves the platform first, confirms availability, then approves the entry.
5. Verify the tag and smoke-test the install.
