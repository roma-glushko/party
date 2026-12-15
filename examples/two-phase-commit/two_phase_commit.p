// Two-Phase Commit (Gray, 1978) — atomic commitment of one transaction across
// several participants, any of which may be unable to commit.
//
// Phase 1 (voting): the coordinator asks every participant to prepare. A participant
// votes Yes (it can commit and will wait for the outcome) or No (it aborts at once).
// Phase 2 (completion): the coordinator commits only if every participant voted Yes.
// A No vote, or a vote timeout, aborts. Every participant is then told the outcome.
//
// Modelled: three participants with nondeterministic votes, two clients submitting
// one transaction each, and a vote timeout that may or may not fire.
// Not modelled: crashes. 2PC blocks if the coordinator crashes after participants
// vote Yes, which is the problem Three-Phase Commit and Paxos Commit address.
//
// Properties:
//   Atomicity    — a transaction commits only if every participant voted Yes, and
//                  all participants are told the same outcome.
//   TxnCompletes — every submitted transaction eventually gets an outcome.
//
// Try breaking it (`party verify` finds each one):
//   - In Coordinator.CollectVotes, drop the `if (!v.yes)` branch     → Atomicity
//   - Commit instead of abort when the vote timeout fires            → Atomicity
//   - Forget to send eOutcome to the client after the last ack       → TxnCompletes
type tTxn = (client: machine, txId: int);

event eSubmit: tTxn;
event ePrepare: (coordinator: machine, txId: int);
event eVote: (participant: machine, txId: int, yes: bool);
event eDecision: (coordinator: machine, txId: int, commit: bool);
event eAck: (participant: machine, txId: int);
event eOutcome: (txId: int, committed: bool);
event eStartVoteTimer: int;
event eVoteTimeout: int;

machine Coordinator {
  var participants: set[machine];
  var timer: machine;
  // 2PC decides one transaction at a time; later submissions wait here.
  var waiting: seq[tTxn];
  var current: tTxn;
  var yesVoters: set[machine];
  var acked: set[machine];
  var commit: bool;

  start state Init {
    entry (ps: set[machine]) {
      participants = ps;
      timer = new VoteTimer(this);
      goto Idle;
    }
  }

  state Idle {
    entry {
      if (sizeof(waiting) > 0) {
        goto CollectVotes;
      }
    }

    on eSubmit do (txn: tTxn) {
      waiting += (sizeof(waiting), txn);
      goto CollectVotes;
    }
    // A timeout can lose the race against the last vote and arrive after the decision.
    ignore eVoteTimeout;
  }

  state CollectVotes {
    entry {
      var p: machine;
      current = waiting[0];
      waiting -= (0);
      yesVoters = default(set[machine]);
      foreach (p in participants) {
        send p, ePrepare, (coordinator = this, txId = current.txId);
      }
      send timer, eStartVoteTimer, current.txId;
    }

    on eSubmit do (txn: tTxn) {
      waiting += (sizeof(waiting), txn);
    }
    on eVote do (v: (participant: machine, txId: int, yes: bool)) {
      if (!v.yes) {
        commit = false;
        goto Decide;
      }
      yesVoters += (v.participant);
      if (sizeof(yesVoters) == sizeof(participants)) {
        commit = true;
        goto Decide;
      }
    }
    on eVoteTimeout do (txId: int) {
      // Timers are not cancelled, so a timeout may belong to an earlier transaction.
      if (txId == current.txId) {
        commit = false;
        goto Decide;
      }
    }
  }

  state Decide {
    entry {
      var p: machine;
      acked = default(set[machine]);
      foreach (p in participants) {
        send p, eDecision, (coordinator = this, txId = current.txId, commit = commit);
      }
    }

    on eAck do (a: (participant: machine, txId: int)) {
      acked += (a.participant);
      if (sizeof(acked) == sizeof(participants)) {
        send current.client, eOutcome, (txId = current.txId, committed = commit);
        goto Idle;
      }
    }
    on eSubmit do (txn: tTxn) {
      waiting += (sizeof(waiting), txn);
    }
    // After an early abort, the remaining votes are still in flight.
    ignore eVote, eVoteTimeout;
  }
}

machine Participant {
  // Transactions voted Yes on: their locks stay held until the outcome arrives.
  var prepared: set[int];

  start state Ready {
    on ePrepare do (req: (coordinator: machine, txId: int)) {
      // Whether the local resource can commit is outside the protocol's control.
      if ($) {
        prepared += (req.txId);
        send req.coordinator, eVote, (participant = this, txId = req.txId, yes = true);
      } else {
        send req.coordinator, eVote, (participant = this, txId = req.txId, yes = false);
      }
    }
    on eDecision do (d: (coordinator: machine, txId: int, commit: bool)) {
      prepared -= (d.txId);
      send d.coordinator, eAck, (participant = this, txId = d.txId);
    }
  }
}

// Stands in for a clock: a vote timeout may fire at any point after voting starts,
// or never, when every vote arrives in time.
machine VoteTimer {
  var coordinator: machine;

  start state Running {
    entry (c: machine) {
      coordinator = c;
    }

    on eStartVoteTimer do (txId: int) {
      if ($) {
        send coordinator, eVoteTimeout, txId;
      }
    }
  }
}

machine Client {
  start state Submitting {
    entry (cfg: (coordinator: machine, txId: int)) {
      send cfg.coordinator, eSubmit, (client = this, txId = cfg.txId);
    }

    on eOutcome do (o: (txId: int, committed: bool)) { }
  }
}

// A No vote is a unilateral abort, so committing that transaction breaks atomicity,
// whichever of the vote and the decision comes first.
spec Atomicity observes eVote, eDecision {
  var votedNo: set[int];
  var outcome: map[int, bool];

  start state Watching {
    on eVote do (v: (participant: machine, txId: int, yes: bool)) {
      if (!v.yes) {
        assert !(v.txId in outcome) || !outcome[v.txId], format("transaction {0} committed although a participant voted No", v.txId);
        votedNo += (v.txId);
      }
    }
    on eDecision do (d: (coordinator: machine, txId: int, commit: bool)) {
      if (d.txId in outcome) {
        assert outcome[d.txId] == d.commit, format("participants of transaction {0} were told different outcomes", d.txId);
      }
      outcome[d.txId] = d.commit;
      if (d.commit) {
        assert !(d.txId in votedNo), format("transaction {0} committed although a participant voted No", d.txId);
      }
    }
  }
}

spec TxnCompletes observes eSubmit, eOutcome {
  var pending: set[int];

  start cold state NothingPending {
    on eSubmit do (txn: tTxn) {
      pending += (txn.txId);
      goto Pending;
    }
    ignore eOutcome;
  }

  hot state Pending {
    on eSubmit do (txn: tTxn) {
      pending += (txn.txId);
    }
    on eOutcome do (o: (txId: int, committed: bool)) {
      pending -= (o.txId);
      if (sizeof(pending) == 0) {
        goto NothingPending;
      }
    }
  }
}

machine Main {
  start state Init {
    entry {
      var participants: set[machine];
      var coordinator: machine;
      participants += (new Participant());
      participants += (new Participant());
      participants += (new Participant());
      coordinator = new Coordinator(participants);
      new Client((coordinator = coordinator, txId = 1));
      new Client((coordinator = coordinator, txId = 2));
    }
  }
}

test TestTwoPhaseCommit [main = Main]: assert Atomicity, TxnCompletes in { Main, Coordinator, Participant, VoteTimer, Client };
