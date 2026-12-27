# CLI integration tests

Run `cargo nextest run --locked -p diapason --test cli_smoke` to exercise the
actual executable. Check retired commands with an invalid worker count to prove
the diagnostic precedes runtime construction. Use isolated homes so the tests
cannot change a developer's settings.

The [offline replay suite](../scripts/acp-replay/README.md) uses VidaiMock to
verify streaming, approvals, cancellation and saved task identity.
