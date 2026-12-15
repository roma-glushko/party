// Ricart–Agrawala (1981) — distributed mutual exclusion: nodes that share no memory
// take turns in a critical section by exchanging messages.
//
// A node that wants the critical section stamps a request with its Lamport clock,
// sends it to every other node, and enters once all of them have replied. A node
// replies at once, unless it is inside the critical section, or is waiting with an
// older request. In those cases it defers the reply until it leaves. Equal timestamps
// are ordered by node id, so every pair of nodes agrees on whose request is older.
//
// Modelled: three nodes that each enter the critical section twice, with any
// interleaving of their messages.
// Not modelled: crashes and message loss. Entering needs a reply from every other
// node, so a single crashed node blocks everyone else.
//
// Properties:
//   MutualExclusion — at most one node is in the critical section at a time.
//   NoStarvation    — every node that asks for the critical section eventually enters.
//
// Try breaking it (`party verify` finds each one):
//   - Compare timestamps only, without the node-id tie-break         → MutualExclusion
//   - Reply to requests while inside the critical section            → MutualExclusion
//   - Make LamportReceive return `clock` unchanged                   → MutualExclusion
//   - Forget the deferred replies when leaving the critical section  → NoStarvation
type tRequest = (node: machine, id: int, ts: int);

event eSetPeers: set[machine];
event eRequest: tRequest;
event eReply: machine;
event eTryEnter;
event eLeaveCS;
event eWantCS: int;
event eEnterCS: int;
event eExitCS: int;

// Lamport's receive rule. A node that granted a request must stamp its own next
// request later; otherwise its request could win priority over the one it already
// granted, and both nodes would hold each other's reply.
fun LamportReceive(clock: int, ts: int): int {
  if (ts > clock) {
    return ts + 1;
  }
  return clock + 1;
}

machine Node {
  var myId: int;
  var peers: set[machine];
  var clock: int;
  var myTs: int;
  var entriesLeft: int;
  var granted: set[machine];
  // Requesters whose reply waits until this node leaves the critical section.
  var deferred: set[machine];

  start state Init {
    entry (id: int) {
      myId = id;
      entriesLeft = 2;
    }

    // A node that already knows its peers may ask this one before it knows its own.
    defer eRequest;
    on eSetPeers do (ps: set[machine]) {
      peers = ps;
      goto Released;
    }
  }

  state Released {
    entry {
      // Asking again via a message lets other nodes take steps in between.
      if (entriesLeft > 0) {
        send this, eTryEnter;
      }
    }

    on eTryEnter goto Wanted;
    on eRequest do (req: tRequest) {
      clock = LamportReceive(clock, req.ts);
      send req.node, eReply, this;
    }
  }

  state Wanted {
    entry {
      var p: machine;
      entriesLeft = entriesLeft - 1;
      clock = clock + 1;
      myTs = clock;
      granted = default(set[machine]);
      announce eWantCS, myId;
      foreach (p in peers) {
        send p, eRequest, (node = this, id = myId, ts = myTs);
      }
    }

    on eReply do (from: machine) {
      granted += (from);
      if (sizeof(granted) == sizeof(peers)) {
        goto Held;
      }
    }
    on eRequest do (req: tRequest) {
      clock = LamportReceive(clock, req.ts);
      if (myTs < req.ts || (myTs == req.ts && myId < req.id)) {
        deferred += (req.node);
      } else {
        send req.node, eReply, this;
      }
    }
  }

  state Held {
    entry {
      announce eEnterCS, myId;
      // Leaving on a later message keeps this node inside while others take steps;
      // a critical section that ends in the handler that began it can never overlap.
      send this, eLeaveCS;
    }

    on eRequest do (req: tRequest) {
      clock = LamportReceive(clock, req.ts);
      deferred += (req.node);
    }
    on eLeaveCS do {
      var d: machine;
      announce eExitCS, myId;
      foreach (d in deferred) {
        send d, eReply, this;
      }
      deferred = default(set[machine]);
      goto Released;
    }
  }
}

spec MutualExclusion observes eEnterCS, eExitCS {
  var occupied: bool;
  var holder: int;

  start state Watching {
    on eEnterCS do (id: int) {
      assert !occupied, format("node {0} entered the critical section while node {1} was inside", id, holder);
      occupied = true;
      holder = id;
    }
    on eExitCS do (id: int) {
      occupied = false;
    }
  }
}

spec NoStarvation observes eWantCS, eEnterCS {
  var waiting: set[int];

  start cold state NobodyWaiting {
    on eWantCS do (id: int) {
      waiting += (id);
      goto SomeoneWaiting;
    }
    ignore eEnterCS;
  }

  hot state SomeoneWaiting {
    on eWantCS do (id: int) {
      waiting += (id);
    }
    on eEnterCS do (id: int) {
      waiting -= (id);
      if (sizeof(waiting) == 0) {
        goto NobodyWaiting;
      }
    }
  }
}

machine Main {
  start state Init {
    entry {
      var nodes: seq[machine];
      var peers: set[machine];
      var n: machine;
      var m: machine;
      nodes += (0, new Node(0));
      nodes += (1, new Node(1));
      nodes += (2, new Node(2));
      foreach (n in nodes) {
        peers = default(set[machine]);
        foreach (m in nodes) {
          if (m != n) {
            peers += (m);
          }
        }
        send n, eSetPeers, peers;
      }
    }
  }
}

test TestRicartAgrawala [main = Main]: assert MutualExclusion, NoStarvation in { Main, Node };
