# Diapason telemetry admission

An event owner supplies the original `ThreadEvent` and a host-issued
`ProjectionContext` to `EventQueue::observe`. Only the independently versioned
projection reaches the queue. Call it once before fan-out. Never enqueue raw
logs, serialized runtime events or records from an external source.

Create a separate queue for each signal. Producers drop the incoming record on
lock contention, encoding failure or exhaustion. A worker drains batches in
insertion order and finishes each batch before requesting another. `dropped()`
is a local cumulative counter. Admission performs no network I/O. The optional
`TelemetryRuntime` scopes observation to one future. Its signal workers send
HTTP/protobuf requests without installing global providers. The trace and
metric SDKs own their own data. Only logs use this event queue.

The queue uses `bytebudget` to charge encoded payloads once and release the
same charge at dequeue. Limits cover 2,048 records and 8 MiB per queue, 16 KiB
per record, and 256 records or 1 MiB per drained batch. Smaller configured
record and queue limits are supported. These bounds exclude queue metadata,
allocator overhead, the encoder's 16 KiB scratch space per concurrent producer
and any transport buffers. They are not RSS limits.

Run the admission and projection suites together with
`cargo nextest run --locked -p diapason-telemetry -p diapason-exec-events --all-features`.
