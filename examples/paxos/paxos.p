// Single-decree Paxos (Lamport, "The Part-Time Parliament", 1998; "Paxos Made Simple",
// 2001) — a group of acceptors agrees on one value, even when several proposers
// compete and messages are lost.
//
// Phase 1 (prepare/promise): a proposer picks a fresh ballot and asks the acceptors to
// promise to ignore lower ballots. An acceptor promises only if the ballot is higher
// than any it has seen, and reports the last value it accepted.
// Phase 2 (accept/accepted): once a majority has promised, the proposer asks the
// acceptors to accept a value: the one accepted at the highest ballot among the
// promises, or its own value if there is none. An acceptor accepts unless it has since
// promised a higher ballot. A value is chosen once a majority accepts it at one ballot.
// Any two majorities share an acceptor, which is how a later ballot finds out about a
// value that may already be chosen.
//
// Modelled: two proposers with different values, three acceptors, a network that may
// lose any request to an acceptor, rejections (nacks) that make a proposer retry with a
// higher ballot for up to three rounds, and a learner that reports each chosen value.
// Not modelled: lost replies, timeouts (a proposer missing replies just waits, which
// cannot break safety), crashes and recovery, and Multi-Paxos (a log of values).
//
// Properties:
//   Agreement — at most one value is ever chosen.
// There is no liveness property: two proposers can pre-empt each other's ballots
// forever, and no deterministic protocol can guarantee consensus in an asynchronous
// network with failures (Fischer, Lynch and Paterson, 1985). Paxos is always safe, and
// makes progress once a single proposer leads.
//
// Try breaking it (`party verify` finds each one):
//   - In Proposer.Prepare, drop `proposal = p.acceptedValue`             → Agreement
//   - In Acceptor, accept without checking `req.ballot >= promised`      → Agreement
//   - Start phase 2 once `sizeof(promisedBy) >= sizeof(acceptors) / 2`   → Agreement
event ePrepare: (proposer: machine, ballot: int);
event ePromise: (acceptor: machine, ballot: int, acceptedBallot: int, acceptedValue: int);
event eAccept: (proposer: machine, ballot: int, value: int);
event eAccepted: (acceptor: machine, ballot: int, value: int);
event eNack: (ballot: int, promised: int);
event eLearned: (ballot: int, value: int);

// Any request may be lost (here about one in four), so each acceptor sees its own subset
// of the rounds in flight.
fun UnreliableBroadcast(receivers: set[machine], e: event, payload: any) {
  var receiver: machine;
  foreach (receiver in receivers) {
    if (choose(4) > 0) {
      send receiver, e, payload;
    }
  }
}

machine Proposer {
  var acceptors: set[machine];
  var id: int;
  var myValue: int;
  var round: int;
  var ballot: int;
  var promisedBy: set[machine];
  // Highest ballot at which a promising acceptor had accepted a value (0 = none).
  var highestAccepted: int;
  var proposal: int;

  start state Init {
    entry (cfg: (acceptors: set[machine], id: int, value: int)) {
      acceptors = cfg.acceptors;
      id = cfg.id;
      myValue = cfg.value;
      goto Prepare;
    }
  }

  state Prepare {
    entry {
      round = round + 1;
      // Bounded so that duelling proposers cannot keep a run going forever.
      if (round > 3) {
        goto GaveUp;
      }
      // Unique per proposer (ids are below 10) and higher than any earlier round.
      ballot = round * 10 + id;
      promisedBy = default(set[machine]);
      highestAccepted = 0;
      proposal = myValue;
      UnreliableBroadcast(acceptors, ePrepare, (proposer = this, ballot = ballot));
    }

    on ePromise do (p: (acceptor: machine, ballot: int, acceptedBallot: int, acceptedValue: int)) {
      // A late promise for a ballot this proposer has already abandoned.
      if (p.ballot != ballot) {
        return;
      }
      promisedBy += (p.acceptor);
      // A value accepted at an earlier ballot may already be chosen: keep proposing it.
      if (p.acceptedBallot > highestAccepted) {
        highestAccepted = p.acceptedBallot;
        proposal = p.acceptedValue;
      }
      if (sizeof(promisedBy) > sizeof(acceptors) / 2) {
        goto Propose;
      }
    }
    on eNack do (n: (ballot: int, promised: int)) {
      if (n.ballot == ballot) {
        round = RoundToBeat(n.promised);
        goto Prepare;
      }
    }
  }

  state Propose {
    entry {
      UnreliableBroadcast(acceptors, eAccept, (proposer = this, ballot = ballot, value = proposal));
    }

    on eNack do (n: (ballot: int, promised: int)) {
      if (n.ballot == ballot) {
        round = RoundToBeat(n.promised);
        goto Prepare;
      }
    }
    // Promises from acceptors beyond the majority are not needed any more.
    ignore ePromise;
  }

  state GaveUp {
    ignore ePromise, eNack;
  }

  // The round to retry from, so that the next ballot beats the one that pre-empted us.
  fun RoundToBeat(promised: int): int {
    if (promised / 10 > round) {
      return promised / 10;
    }
    return round;
  }
}

machine Acceptor {
  var learner: machine;
  // Ballots start at 11, so 0 means nothing promised or accepted yet.
  var promised: int;
  var acceptedBallot: int;
  var acceptedValue: int;

  start state Serving {
    entry (l: machine) {
      learner = l;
    }

    on ePrepare do (req: (proposer: machine, ballot: int)) {
      if (req.ballot > promised) {
        promised = req.ballot;
        send req.proposer, ePromise, (acceptor = this, ballot = req.ballot, acceptedBallot = acceptedBallot, acceptedValue = acceptedValue);
      } else {
        send req.proposer, eNack, (ballot = req.ballot, promised = promised);
      }
    }
    on eAccept do (req: (proposer: machine, ballot: int, value: int)) {
      // The proposer of the promised ballot chose its value assuming this acceptor
      // would not accept anything lower.
      if (req.ballot >= promised) {
        promised = req.ballot;
        acceptedBallot = req.ballot;
        acceptedValue = req.value;
        send learner, eAccepted, (acceptor = this, ballot = req.ballot, value = req.value);
      } else {
        send req.proposer, eNack, (ballot = req.ballot, promised = promised);
      }
    }
  }
}

machine Learner {
  var majority: int;
  var acceptedBy: map[int, set[machine]];

  start state Learning {
    entry (numAcceptors: int) {
      majority = numAcceptors / 2 + 1;
    }

    on eAccepted do (a: (acceptor: machine, ballot: int, value: int)) {
      if (!(a.ballot in acceptedBy)) {
        acceptedBy[a.ballot] = default(set[machine]);
      }
      acceptedBy[a.ballot] += (a.acceptor);
      // Report each ballot once, when it first reaches a majority.
      if (sizeof(acceptedBy[a.ballot]) == majority) {
        announce eLearned, (ballot = a.ballot, value = a.value);
      }
    }
  }
}

// Several ballots may reach a majority, but they must all carry the same value.
spec Agreement observes eLearned {
  var chosen: int;

  start state NothingChosen {
    on eLearned do (l: (ballot: int, value: int)) {
      chosen = l.value;
      goto ValueChosen;
    }
  }

  state ValueChosen {
    on eLearned do (l: (ballot: int, value: int)) {
      assert l.value == chosen, format("ballot {0} chose {1}, but {2} was already chosen", l.ballot, l.value, chosen);
    }
  }
}

machine Main {
  start state Init {
    entry {
      var numAcceptors: int;
      var learner: machine;
      var acceptors: set[machine];
      numAcceptors = 3;
      learner = new Learner(numAcceptors);
      while (sizeof(acceptors) < numAcceptors) {
        acceptors += (new Acceptor(learner));
      }
      new Proposer((acceptors = acceptors, id = 1, value = 100));
      new Proposer((acceptors = acceptors, id = 2, value = 200));
    }
  }
}

test TestPaxos [main = Main]: assert Agreement in { Main, Proposer, Acceptor, Learner };
