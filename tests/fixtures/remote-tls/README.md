# Remote-transport TLS fixtures

Test-only material for `tests/storage_engine.rs`
(`remote_transport_verifies_tls_for_https_and_libsql_urls_and_keeps_plain_http`). Nothing here
is trusted by any system; the CA private key was discarded after signing the leaf.

| File | Content |
| --- | --- |
| `ca.cert.der` | Self-signed P-256 CA, `CN=hrrdarr test CA (not trusted anywhere)`, valid 2026-12-13 to 2046-12-08 |
| `leaf.cert.der` | P-256 server certificate signed by that CA, `CN=localhost`, SAN `DNS:localhost, IP:127.0.0.1`, EKU `serverAuth`, same validity |
| `leaf.key.der` | PKCS#8 private key for the leaf (loopback test use only) |

Regenerate (OpenSSL 3 or later) in an empty scratch directory, then copy the three DER files here:

```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -keyout ca.key -out ca.pem \
  -days 7300 -subj "/CN=hrrdarr test CA (not trusted anywhere)" \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign"
openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -keyout leaf.key -out leaf.csr \
  -subj "/CN=localhost"
printf 'basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\nsubjectAltName=DNS:localhost,IP:127.0.0.1\n' > leaf.ext
openssl x509 -req -in leaf.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out leaf.pem -days 7300 -extfile leaf.ext
openssl x509 -in ca.pem -outform der -out ca.cert.der
openssl x509 -in leaf.pem -outform der -out leaf.cert.der
openssl pkcs8 -topk8 -nocrypt -in leaf.key -outform der -out leaf.key.der
rm ca.key
```
