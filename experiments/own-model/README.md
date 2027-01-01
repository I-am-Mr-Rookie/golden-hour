# Synthetic tree-model experiment

On 1 January 2027 we tested a histogram gradient-boosted tree as an alternative to the LLM judgment lane. The generator uses invented account types and fixed seeds; it reads no organizer or customer data. The label is the synthetic account's role. Confidence here means a predicted probability of at least 0.75, not permission to freeze.

| Evaluation | Positive accounts flagged confidently | Honest accounts incorrectly flagged confidently |
|---|---|---|
| Same account patterns as training | 99% | 0.5% |
| Hold out each pattern in turn | 47% | 27.6% |

These event measurements are synthetic classifier predictions, not live bank actions. The held-out result was the reason to reject the tree as the production judge: adding more examples of familiar patterns did not fix generalization. The deployed system instead uses deterministic guards and evidence-bound judgment for ambiguous cases.

From this directory, with Python, NumPy and scikit-learn available, run `python train.py` for the same-pattern and held-out checks, or `python more_kinds.py 10 8000` to vary the number of training patterns and samples. Both generate data in memory; neither calls a provider or the City API. No dataset or trained model is bundled.
