| System | Mode | Precision | Recall | Accuracy | F1 | Time (1 thread) | Identical output |
|---|---|---|---|---|---|---|---|
| crate rs-trafilatura | default | 0.850 | 0.936 | 0.886 | 0.891 | 13.40s | 2/990 vs trafilatura 2.4.0 |
| trafilatura 2.4.0 | fallback | 0.908 | 0.948 | 0.926 | 0.928 | 11.22s | (reference) |
| rustfilatura | fallback | 0.908 | 0.948 | 0.926 | 0.928 | 2.11s | 990/990 vs trafilatura 2.4.0 |
| trafilatura-rs (PyPI, Hexay) | fallback | 0.907 | 0.946 | 0.925 | 0.926 | 2.48s | 980/990 vs trafilatura 2.3.1 |
| trafilatura 2.3.1 | fallback | 0.907 | 0.946 | 0.925 | 0.926 | 15.50s | (reference) |
| crate trafilatura (nchapman) | fallback | 0.897 | 0.936 | 0.914 | 0.916 | 8.60s | 3/990 vs trafilatura 2.4.0 |
| trafilatura 2.4.0 | fast | 0.908 | 0.936 | 0.921 | 0.922 | 8.99s | (reference) |
| rustfilatura | fast | 0.908 | 0.936 | 0.921 | 0.922 | 1.61s | 990/990 vs trafilatura 2.4.0 |
| trafilatura-rs (PyPI, Hexay) | fast | 0.907 | 0.934 | 0.919 | 0.920 | 1.89s | 990/990 vs trafilatura 2.3.1 |
| trafilatura 2.3.1 | fast | 0.907 | 0.934 | 0.919 | 0.920 | 10.31s | (reference) |
| crate trafilatura (nchapman) | fast | 0.903 | 0.920 | 0.911 | 0.911 | 5.21s | 7/990 vs trafilatura 2.4.0 |

rustfilatura `extract_many` (all cores, fallback): 0.32s for 990 documents
