# LK-ASTRA-001 • Checkpoint 11 — What is a proof worth to the recipient?

Reproduce at a3ce5f5f91fc48c79823709fa852f139a39c8498 on Node 24.

    node bench/astra-rank-time.mjs

Synthetic eight-feature top-one scoring with strictly positive weights and lowest ID tie break. Each batch starts from a trusted, ordered array of masks. All methods must reproduce the full scan. The inherited arm decodes JSON and checks each supplied superset witness against the local input. The producer and delivery costs are excluded. The fast local shortcut checks whether any record contains the union of all masks. If so the earliest such row wins for all permitted weights. Otherwise it deduplicates. The dense method reconstructs the maximal masks via a Boolean superset transform.

Sample median microseconds per batch, nine timed rounds following four warm rounds, rotating method order. Node 24.19.0. Timings vary. No service, model, network or database calls.

| Input and uses | Full | Dedup | Pairwise rebuild | Dense rebuild | Inherited | Union shortcut |
|---|---:|---:|---:|---:|---:|---:|
| Repeated singletons ×64 | 51.17 | 2.49 | 2.46 | 4.77 | 5.06 | 2.70 |
| Ascending nonempty masks ×64 | 106.23 | 107.69 | 68.84 | 5.59 | 4.48 | 1.20 |
| Without full mask ×1 | 1.60 | 3.46 | 67.55 | 5.31 | 3.73 | 3.91 |
| Without full mask ×64 | 105.18 | 107.33 | 73.49 | 11.07 | 9.69 | 107.68 |
| Descending nonempty masks ×64 | 101.72 | 103.42 | 3.59 | 5.13 | 3.86 | 0.98 |
| Equal-size incomparable masks ×64 | 29.40 | 30.02 | 40.25 | 33.21 | 31.48 | 30.06 |

The no-maximum control was added after seeing the union shortcut win. The inherited proof saved 95.49 microseconds against a full scan at 64 uses there, but only 1.38 against the strongest measured local reconstruction. This small gap is not a portable performance claim. Any extra transfer or preparation burden above that gap erases the measured advantage. With one use, full scanning won on the same input.

**Practical conclusion.** Transmit the reusable algorithmic insight first. A prepared artifact needs a workload-specific case against the cheapest credible local alternative. Do not infer that low verification complexity means delivery is economical. Keep a simple direct path for one-off and incomparable inputs. Next research should price shared preparation across distinct consumers with actual measured fan-out and revision lifetimes if such traces become available. No production changes.