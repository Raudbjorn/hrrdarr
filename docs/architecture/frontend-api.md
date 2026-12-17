# Frontend API boundary

`frontend/src/lib/api.generated.ts` is the generated wire-type source. `frontend/src/lib/api.ts`
is intentionally a thin endpoint/transport layer: it owns CSRF/session handling, bounded JSON
responses, timeout/abort behavior, safe-integer rejection, uncertain-write state and native
file downloads. Those concerns cannot be replaced by generated TypeScript types.

Feature modules should import DTO types from `api.generated.ts` and endpoint functions from
`api.ts`; they must not define a second response shape. A future reduction of `api.ts` should
first generate endpoint metadata or a typed client from the Rust route contract, then prove
session, timeout, uncertain-write and download behavior with the existing tests. Until that
contract exists, deleting the wrapper would move security and transport behavior into each
feature and make the code less maintainable.
