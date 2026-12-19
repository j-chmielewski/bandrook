# Comments Spec

## When to comment

Write a comment when it gives the reader a fact they need to use or change the code correctly. Explain an assumption, a constraint, an edge case, or why an apparently simpler implementation would be wrong. Name the concrete fact and its consequence.

Skip comments that merely repeat a name, type, or statement. Before adding one, check whether a clearer name or simpler code would make it unnecessary. A short rustdoc summary is useful when it explains a type's role in the domain or an operation's contract.

Preserve existing comments that are accurate, clear, and useful. When editing for style, keep their meaning and scope. Change the substance only to correct an error or resolve a specific ambiguity. Add a new detail where it applies instead of replacing a good description with it.

## Where to put it

- Module docs explain what the module owns or which specification it implements.
- Type docs explain what the type represents in the domain. Put persistence behavior, uniqueness rules, and operation-specific constraints on the relevant method or field.
- Field docs explain what the name and type leave open. Document units, encoding, the meaning of `None`, the perspective used for a direction, or what a counter counts when that matters. Explain deliberate storage choices and their consequences. Leave self-explanatory fields undocumented.
- Function docs explain what callers need to know, such as valid inputs, what an absent result means, or when an operation changes state. Use a concrete example if it makes the contract clearer.
- Inline comments explain local decisions, such as why a library call needs a guard or why operations must run in a particular order.

## Comments for critical paths and complex code blocks

When writing, changing, or reviewing a critical path, always add or preserve inline comments that explain its key stages and the guarantees they provide. Critical paths include authorization, cryptographic verification, and writes where ordering, concurrency, or rollback affects correctness. Follow the flow into helper functions and document the constraints where they are enforced.

Always comment complex or non-obvious operations, even outside critical paths. Put a short comment immediately before the relevant block. Explain what it achieves, why the ordering or checks matter, and what later stages rely on. For example, explain which bytes a signature covers, why authorization is rechecked under a lock, or which writes must commit together. Cite the protocol or format when it explains a requirement.

Group related statements under one comment. On a critical path, explain the purpose of each key stage without narrating routine statements line by line.

## Style

Keep comments concise. Use complete sentences that start with a capital letter and end with a period. Use a second sentence or a short paragraph when it takes more than one sentence to explain the reason. Do not use semicolons, em dashes, or en dashes. Prefer direct statements over the form "X, not Y".

## Examples

The LDAP examples below use Defguard’s rules for parsing distinguished names.

State the assumption and explain why it matters:

```rust
/// Returns the byte index of the first unescaped separator.
///
/// The separator must be ASCII. An ASCII byte cannot occur inside a multibyte UTF-8 character,
/// so a byte-wise match always lands on a character boundary.
```

Show a concrete input and explain the failure case:

```rust
/// Decodes escapes in an RDN value. `Doe\, John` and `Doe\2c John` both decode to `Doe, John`.
///
/// Returns `None` for malformed escapes or invalid UTF-8. Defguard stores the decoded name as
/// text and rejects bytes it cannot preserve faithfully.
```

Explain the guard rather than restating its predicate:

```rust
// `from_str_radix` accepts a leading plus sign, so it would read `\+a` as a hex pair.
```

Explain why a cryptographic stage uses the original bytes and where it belongs in the sequence. In this Defguard example, the attestation key (AK) signs the encoded structure:

```rust
// The AK signed the original TPM attestation bytes. Verify those exact bytes
// before interpreting the Certify fields.
```

In Defguard, a `ConnectionEvent` represents a traffic flow reported by a gateway. `source_ip` needs no comment, but these fields benefit from one:

```rust
/// Stores the gateway ID without a foreign key so events survive gateway deletion.
pub gateway_id: Id,
/// Uses the IANA protocol number, such as 6 for TCP or 17 for UDP.
pub protocol: i32,
/// Counts bytes sent by the VPN device.
pub upload_bytes: i64,
/// Counts packets combined into this event.
pub count: i64,
```

# Business operation logging

## Log the start, result, and failure

Every business operation must log its intent at `DEBUG` before doing any work. Name the operation and include the parameters that help explain or identify the attempt. Pick a few useful fields, such as a device ID, a backend name, or the number of records. Avoid dumping requests, responses, or whole structs.

If a problem occurs, log it where there is enough context to explain what failed. Use `WARN` for a recoverable problem, a fallback, or a failure that does not prevent the enclosing operation from completing. Use `ERROR` for an unexpected failure that prevents the operation from completing. Routine validation rejections need not be logged as server errors. Log the cause when it is safe to do so, or use a safe error code or category if the error text can contain sensitive data. Avoid logging the same failure again at every layer that forwards it.

On success, log the completed operation at `INFO` after the result is known and, for writes, after the transaction commits. If a step was skipped or failed but the enclosing operation continued, describe what actually completed. Do not report the skipped step as a success.

## Keep related events easy to find

Use consistent wording and repeat the same safe identifiers on the start, failure, and completion events. Reuse an existing request ID or tracing span when concurrent attempts would otherwise be hard to distinguish. Use structured fields where the module already uses structured logging. An enrollment token, authentication session ID, or cookie is not a correlation ID to log.

Never log credentials, private keys or protected key blobs, activation secrets, or raw attestation evidence. Avoid logging large objects even at `DEBUG`. Prefer an identifier, a count, a status, or another small, non-sensitive summary.

## Place logs at operation boundaries

Usually the `DEBUG` event belongs at the top of the function and the `INFO` event just before the successful return. Capture failures before returning when an error would otherwise be propagated silently. Put these logs at the business operation boundary rather than repeating them in each helper.

If a function performs several substantial stages, add `DEBUG` before and `INFO` after a stage when its completion is useful on its own. For example, saving a WireGuard configuration and completing TPM attestation have different outcomes. Log them separately so a failed attestation does not obscure a successful registration. Do not add start and completion events to routine assignments, conversions, or individual statements within a stage.

## Example

For device creation during enrollment, the same device name ties the messages together when it is appropriate to log it:

```text
DEBUG Creating device: device_name="work laptop"
INFO  Created device: device_name="work laptop"
```

If creation fails unexpectedly, emit the failure instead of the completion event:

```text
DEBUG Creating device: device_name="work laptop"
ERROR Device creation failed: device_name="work laptop", stage=proxy_request, code=unavailable
```

If several attempts can share the same name, include a safe request ID on both events. The enrollment cookie, WireGuard key material, and full proxy response do not belong in either event.

# Testing

Test behavior that matters to users and callers. Coverage can point to gaps, but
it is not a reason to add a test. Before adding one, name the regression it would
catch. Do not duplicate a guarantee already covered at the right level.

- Cover the main success path and failures that change the outcome or leave
  persistent state behind. For example, a failed configuration write must prevent
  attestation, but a failed attestation must leave a saved configuration usable.
- Exercise the production path through its public API or the same entry point
  used by production. Do not rebuild its workflow in a fixture. Use a unit test
  for an isolated rule and an integration or contract test when the guarantee
  depends on several components working together.
- Use real components where they provide the guarantee being tested. For example,
  use isolated SQLite to check that a write committed, and mock a remote service
  when only its response matters. Prefer an emulator where it can exercise the
  hardware contract. Keep tests requiring dedicated equipment or setup opt-in.
- Start test function names with `test_`, followed by the behavior being tested.
- Keep Rust tests and test-only helpers in separate files so production modules
  stay readable. For unit tests that need private items, use a `#[cfg(test)]`
  declaration followed by `mod tests;` and put the implementation in
  `module/tests.rs` for either `module.rs` or `module/mod.rs`. Keep integration
  and contract tests in dedicated files, following the crate's existing layout.

# Rust formatting

Run `cargo fmt`. Leave one blank line between structs, enums, functions, methods and `impl` blocks. Keep attributes and documentation attached to their declaration. Separate substantial enum variants and logical sections of longer functions with one blank line. Keep related constants and simple declarations compact.

# Error handling

Propagate fallible operations with context. Handle missing devices, disconnected workers and invalid user input without panicking. Reserve `expect` for internal invariants and explain the guarantee in its message. Preserve finalized recordings and existing preferences on failure.

# Checks

Use `devenv shell -- check-all` or run the commands in README. Check both the default and CLI-only builds. Do not start receiver discovery, access hardware or play audio during automated checks. Isolate GUI configuration during smoke tests. Never commit recordings, device identifiers or session logs.
