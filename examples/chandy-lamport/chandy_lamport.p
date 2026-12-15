// Chandy–Lamport snapshot (Chandy & Lamport, 1985) — record a consistent global
// state of a running distributed system without pausing it.
//
// A process starts a snapshot by recording its own state and sending a marker on
// every outgoing channel. A process that gets its first marker does the same, and
// records the channel the marker came on as empty. Anything arriving on a channel
// after the receiver recorded its state, but before that channel's marker, was in
// flight at the cut and becomes the channel's recorded state. A process's part is
// complete once a marker has arrived on every incoming channel.
// The algorithm needs FIFO channels. P delivers the events one machine sends to
// another in the order they were sent, which is exactly that guarantee.
//
// Modelled: a bank of three fully connected branches. Each makes three transfers of
// a nondeterministic amount to a nondeterministic branch, while branch 0 starts one
// snapshot at a nondeterministic moment.
// Not modelled: repeated or concurrent snapshots, and failures. The algorithm
// assumes reliable channels and processes.
//
// Properties:
//   ConservedTotal    — the snapshot accounts for exactly the money in the bank:
//                       recorded balances plus money recorded in flight.
//   SnapshotCompletes — once a snapshot starts, every branch completes its part.
//
// Try breaking it (`party verify` finds each one):
//   - In Branch's eTransfer handler, drop the line adding to recordedInFlight  → ConservedTotal
//   - Keep recording a channel after its marker: drop `&& !(t.from in closed)` → ConservedTotal
//   - In RecordLocalState, forget to send the markers                          → SnapshotCompletes
type tPart = (branch: machine, balance: int, inFlight: int);

event eSetPeers: set[machine];
event eTick;
event eTransfer: (from: machine, amount: int);
event eMarker: machine;
event eBranchOpened: (branch: machine, balance: int);
event eSnapshotStarted;
event eSnapshotPart: tPart;

machine Branch {
  var peers: set[machine];
  var balance: int;
  var transfersLeft: int;
  var isInitiator: bool;
  var recorded: bool;
  var recordedBalance: int;
  var recordedInFlight: int;
  // Incoming channels whose marker has arrived: their recorded state is final.
  var closed: set[machine];

  start state Open {
    entry (cfg: (balance: int, isInitiator: bool)) {
      balance = cfg.balance;
      isInitiator = cfg.isInitiator;
      transfersLeft = 3;
      announce eBranchOpened, (branch = this, balance = balance);
    }

    // Branches that know their peers may send to this one before it knows its own, and
    // a first marker must be passed on to every peer. Deferring transfers along with
    // markers keeps each channel in order.
    defer eMarker, eTransfer;
    on eSetPeers do (ps: set[machine]) {
      peers = ps;
      send this, eTick;
      goto Banking;
    }
  }

  state Banking {
    // Transfers are spread over self-sent ticks so that markers can arrive between them.
    on eTick do {
      var payee: machine;
      var amount: int;
      if (isInitiator && !recorded && (transfersLeft == 0 || $)) {
        announce eSnapshotStarted;
        RecordLocalState();
      }
      if (transfersLeft > 0) {
        transfersLeft = transfersLeft - 1;
        payee = choose(peers);
        // Three transfers of at most 30 can never overdraw an opening balance of 100.
        amount = 10 * (1 + choose(3));
        balance = balance - amount;
        send payee, eTransfer, (from = this, amount = amount);
        send this, eTick;
      }
    }
    on eTransfer do (t: (from: machine, amount: int)) {
      balance = balance + t.amount;
      // Sent before the sender's snapshot but received after ours: in flight at the cut.
      if (recorded && !(t.from in closed)) {
        recordedInFlight = recordedInFlight + t.amount;
      }
    }
    on eMarker do (from: machine) {
      if (!recorded) {
        RecordLocalState();
      }
      // With FIFO channels, everything sent on this channel before the marker has arrived.
      closed += (from);
      if (sizeof(closed) == sizeof(peers)) {
        announce eSnapshotPart, (branch = this, balance = recordedBalance, inFlight = recordedInFlight);
      }
    }
  }

  fun RecordLocalState() {
    var p: machine;
    recorded = true;
    recordedBalance = balance;
    // Each marker precedes every later transfer on its channel, so receivers can tell
    // money sent before this snapshot from money sent after it.
    foreach (p in peers) {
      send p, eMarker, this;
    }
  }
}

// Money only moves between branches, so a consistent cut must account for exactly
// the money the branches opened with.
spec ConservedTotal observes eBranchOpened, eSnapshotPart {
  var opening: map[machine, int];
  var parts: map[machine, int];

  start state Checking {
    on eBranchOpened do (b: (branch: machine, balance: int)) {
      opening[b.branch] = b.balance;
    }
    on eSnapshotPart do (p: tPart) {
      var b: machine;
      var expected: int;
      var total: int;
      parts[p.branch] = p.balance + p.inFlight;
      // A part completes only after every branch has sent its marker, so every
      // branch has opened by the time the first part arrives.
      if (sizeof(parts) == sizeof(opening)) {
        foreach (b in keys(opening)) {
          expected = expected + opening[b];
          total = total + parts[b];
        }
        assert total == expected, format("snapshot records {0} but the bank holds {1}", total, expected);
      }
    }
  }
}

spec SnapshotCompletes observes eBranchOpened, eSnapshotStarted, eSnapshotPart {
  var branches: set[machine];
  var completed: set[machine];

  start cold state NotStarted {
    on eBranchOpened do (b: (branch: machine, balance: int)) {
      branches += (b.branch);
    }
    on eSnapshotStarted goto InProgress;
  }

  // The initiator may start before every branch has opened.
  hot state InProgress {
    on eBranchOpened do (b: (branch: machine, balance: int)) {
      branches += (b.branch);
    }
    on eSnapshotPart do (p: tPart) {
      completed += (p.branch);
      if (sizeof(completed) == sizeof(branches)) {
        goto Complete;
      }
    }
  }

  cold state Complete {
  }
}

machine Main {
  start state Init {
    entry {
      var branches: seq[machine];
      var peers: set[machine];
      var b: machine;
      var other: machine;
      branches += (0, new Branch((balance = 100, isInitiator = true)));
      branches += (1, new Branch((balance = 100, isInitiator = false)));
      branches += (2, new Branch((balance = 100, isInitiator = false)));
      foreach (b in branches) {
        peers = default(set[machine]);
        foreach (other in branches) {
          if (other != b) {
            peers += (other);
          }
        }
        send b, eSetPeers, peers;
      }
    }
  }
}

test TestChandyLamport [main = Main]: assert ConservedTotal, SnapshotCompletes in { Main, Branch };
