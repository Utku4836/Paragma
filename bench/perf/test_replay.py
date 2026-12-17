"""python -I bench/perf/test_replay.py"""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from replay import Corpus, Policy, evaluate, held_out, replay


class Fixture(Corpus):
    def __init__(self):
        self.postings = {"alpha": {"a", "b"}, "aplha": {"c"}}
        self.title = {"a": {"alpha"}, "b": {"alpha"}, "c": {"aplha"}}
        self.cost = {"a": 10, "b": 5, "c": 3}
        self.neighbors = {"a": {"c"}}


class Replay(unittest.TestCase):
    def setUp(self):
        self.corpus = Fixture()
        self.case = dict(hits=["a", "b", "c"], terms=["c"])

    def test_budget_skips_but_does_not_truncate(self):
        self.assertEqual(replay(self.corpus, self.case, Policy(), 8), ["b", "c"])
        self.assertEqual(replay(self.corpus, self.case, Policy(), 2), [])

    def test_expansion_requires_unique_swap(self):
        self.assertEqual(self.corpus.expanded("alhpa"), {"alhpa", "alpha"})
        self.corpus.postings["alhap"] = {"d"}
        self.assertEqual(self.corpus.expanded("alhpa"), {"alhpa"})
        self.assertEqual(self.corpus.expanded("alpha"), {"alpha"})

    def test_mmr_and_links(self):
        self.assertEqual(replay(self.corpus, self.case, Policy(diversity=0.15), 30), ["a", "c", "b"])
        case = dict(hits=["a"], terms=[])
        self.corpus.neighbors["c"] = {"b"}
        self.assertEqual(replay(self.corpus, case, Policy(links=0.2), 30), ["a", "c"])

    def test_no_learning_from_held_out_even_when_it_would_help(self):
        ids = ["n" + str(i) for i in range(30)]
        train = next(i for i in ids if not held_out({"expect": i}))
        held = next(i for i in ids if held_out({"expect": i}))
        self.corpus.cost.update({train: 1, held: 1})
        self.corpus.title.update({train: {"train"}, held: {"held"}})
        cases = [
            dict(hits=[train], terms=[train], kind="test", query="q", expect=train, inactive=False),
            dict(hits=[], terms=[held], kind="test", query="q1", expect=held, inactive=False),
            dict(hits=[], terms=[held], kind="test", query="q2", expect=held, inactive=False),
        ]
        r = evaluate(self.corpus, cases, 1000)
        self.assertEqual((r["train"], r["held_out"]), (1, 2))
        self.assertEqual(r["before"], r["after"])
        self.assertEqual(r["policy"]["lexical"], 0)
        self.assertEqual(r["miss_counts"], {"only-in-expanded-title-list": 2})


if __name__ == "__main__":
    unittest.main()
