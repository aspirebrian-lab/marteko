# MartekoDB over-memory check on real Azure

## Result

Passed the end-to-end spill and abrupt-restart check against Azure Blob Storage. In a release-mode
run on Windows, MartekoDB stored 72 MiB of row data with a 16 MiB database-memory budget. The writer
process exited without closing the store. A new process reopened the same database and verified
all 72 rows and their contents.

## Measurement

| Measure | Result |
| --- | ---: |
| Azure | Standard_LRS, West Europe; private Blob container; HTTPS/TLS 1.2 |
| Authentication | Entra access token from `az login`; Storage Blob Data Contributor |
| MartekoDB budget | 16 MiB (current minimum) |
| Data written | 72 rows × 1 MiB = 72 MiB |
| Release write phase | 18.79 s (about 3.83 MiB/s of logical row data) |
| Write-phase client calls | 15 GET, 90 PUT, 2 DELETE; 107 total |
| Write request/response bodies | 118,493,482 B sent; 8,064 B received |
| Reopen and verify | 5.91 s |
| Recovery client calls | 15 GET; 15 total |
| Recovery request/response bodies | 0 B sent; 108,009,510 B received |
| Writer test-process working set | 5 MiB baseline; 249 MiB peak; 200 MiB at exit |
| Recovery test-process working set | 6 MiB baseline; 127 MiB peak; 24 MiB after scan |

The working-set measurement is the whole Rust test process, including its harness, runtime, request
buffers and allocator. It is not the database page-cache budget. The 16 MiB setting bounds the
database's fresh data and cached pages, but does not cap total app-process RAM. This run therefore
does not claim that a process configured with 16 MiB uses at most 16 MiB of physical RAM. It does
show that the recovered 72 MiB dataset is not retained fully in working memory after the scan.

Azure Monitor's `Transactions` metric for the isolated 23:23–23:25 UTC interval recorded 122 service
transactions, matching the client's 122 calls (write plus recovery). The API breakdown was 25
`GetBlob` + 5 `ListBlobs` reads, 80 `AppendBlock` + 4 `PutBlob` + 4 `PutBlock` + 2 `PutBlockList`
writes, and 2 `DeleteBlob` deletes. The metric bucket with activity was 23:24 UTC. Request-body
totals exclude HTTP headers and TLS framing; the count is actual service transactions, but this
single run is not an invoice amount. Pricing also depends on region, redundancy tier and transaction
classes.

## Reproduce

The opt-in test is `live_blob_larger_than_memory_survives_abrupt_stop` in
`marteko-server/src/own/cloud_tests.rs`. It needs a private Blob container, `az login`, and
`Storage Blob Data Contributor` on the storage account. Set `MARTEKO_AZURE_TEST_ADDRESS` and a new
`MARTEKO_AZURE_TEST_DATABASE`, then follow the command in [`benchmarks/README.md`](../README.md#martekodb-over-memory-check-on-real-azure).
The test uses a child process and deliberately exits it without dropping the database store.

## Limits

- One Windows machine and one Azure region; no Linux, managed-identity deployment, or multi-writer
  performance test.
- One 72 MiB dataset and one run; timings are functional-test measurements, not a Big Bench result.
- The database budget has a 16 MiB minimum. The run did not measure total Azure billing cost.
- The temporary test storage account and its role assignment were deleted after measurement.
