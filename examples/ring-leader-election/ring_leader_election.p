// Chang–Roberts leader election (Chang & Roberts, 1979) — the nodes of a
// unidirectional ring, each with a unique id, agree that the highest id leads.
//
// A node that wakes up sends its own id clockwise. A node passes on ids higher
// than its own. A lower id is replaced by the node's own id if the node has not yet
// taken part, and dropped if it has. Only the highest id survives a full trip, so the
// node that gets its own id back is the leader. It then sends an "elected" message
// around the ring so every node learns the result.
//
// Modelled: five nodes with the ids in any order around the ring, and any non-empty
// set of nodes waking up on their own, possibly after election messages reach them.
// Not modelled: crashes and message loss. One crashed node breaks the ring.
//
// Properties:
//   SingleLeader          — every node learns the same leader, and it has the
//                           highest id in the ring.
//   LeaderEventuallyKnown — every node eventually learns who the leader is.
//
// Try breaking it (`party verify` finds each one):
//   - Let a participant pass on a lower id instead of dropping it
//     → SingleLeader (several nodes get their own id back)
//   - Let a node that has not taken part pass on a lower id instead of its own
//     → SingleLeader (the leader is not the highest id)
//   - Forget to pass the eElected message on → LeaderEventuallyKnown
event eSetNext: (next: machine, initiator: bool);
event eWakeUp;
event eElection: int;
event eElected: int;
event eNodeStarted: int;
event eLeaderKnown: (node: int, leader: int);

machine Node {
  var myId: int;
  var next: machine;
  // Set once this node has sent an election message, so it never sends its own id twice.
  var participant: bool;
  var leader: int;

  start state Init {
    entry (id: int) {
      myId = id;
      announce eNodeStarted, myId;
    }

    // The previous node may start the election before this node learns its next node.
    defer eElection;
    on eSetNext do (cfg: (next: machine, initiator: bool)) {
      next = cfg.next;
      // Waking up is spontaneous: election messages from other nodes may arrive first.
      if (cfg.initiator) {
        send this, eWakeUp;
      }
      goto Running;
    }
  }

  state Running {
    on eWakeUp do {
      if (!participant) {
        participant = true;
        send next, eElection, myId;
      }
    }
    on eElection do (id: int) {
      if (id > myId) {
        participant = true;
        send next, eElection, id;
      } else if (id < myId) {
        // A participant has already sent an id higher than this one, so it can drop it.
        if (!participant) {
          participant = true;
          send next, eElection, myId;
        }
      } else {
        // Every other node passed this id on, so none has a higher one.
        leader = myId;
        announce eLeaderKnown, (node = myId, leader = myId);
        send next, eElected, myId;
      }
    }
    on eElected do (l: int) {
      // The leader's own message coming back means the whole ring has learned the result.
      if (l != myId) {
        leader = l;
        announce eLeaderKnown, (node = myId, leader = l);
        send next, eElected, l;
      }
    }
  }
}

// Nodes report their ids as they start, so this spec needs no knowledge of the ring.
// The winning id travels the whole ring before anyone learns the leader, so by then
// every node has started and highestId is the highest id in the ring.
spec SingleLeader observes eNodeStarted, eLeaderKnown {
  var highestId: int;
  var leader: int;
  var hasLeader: bool;

  start state Watching {
    on eNodeStarted do (id: int) {
      if (id > highestId) {
        highestId = id;
      }
    }
    on eLeaderKnown do (k: (node: int, leader: int)) {
      if (hasLeader) {
        assert k.leader == leader, format("node {0} follows leader {1}, but leader {2} was already elected", k.node, k.leader, leader);
      }
      leader = k.leader;
      hasLeader = true;
      assert leader == highestId, format("leader {0} does not have the highest id {1}", leader, highestId);
    }
  }
}

spec LeaderEventuallyKnown observes eNodeStarted, eLeaderKnown {
  // Started nodes that have not learned the leader yet.
  var uninformed: set[int];

  start cold state AllInformed {
    on eNodeStarted do (id: int) {
      uninformed += (id);
      goto Electing;
    }
    ignore eLeaderKnown;
  }

  hot state Electing {
    on eNodeStarted do (id: int) {
      uninformed += (id);
    }
    on eLeaderKnown do (k: (node: int, leader: int)) {
      uninformed -= (k.node);
      if (sizeof(uninformed) == 0) {
        goto AllInformed;
      }
    }
  }
}

machine Main {
  start state Init {
    entry {
      var ringSize: int;
      var unusedIds: set[int];
      var nodes: seq[machine];
      var initiators: set[int];
      var id: int;
      var i: int;
      ringSize = 5;
      i = 1;
      while (i <= ringSize) {
        unusedIds += (i);
        i = i + 1;
      }
      i = 0;
      while (i < ringSize) {
        // Drawing ids in any order explores every arrangement around the ring.
        id = choose(unusedIds);
        unusedIds -= (id);
        nodes += (i, new Node(id));
        if ($) {
          initiators += (i);
        }
        i = i + 1;
      }
      // The election needs at least one node to start it.
      if (sizeof(initiators) == 0) {
        initiators += (choose(ringSize));
      }
      i = 0;
      while (i < ringSize) {
        send nodes[i], eSetNext, (next = nodes[(i + 1) % ringSize], initiator = i in initiators);
        i = i + 1;
      }
    }
  }
}

test TestRingLeaderElection [main = Main]: assert SingleLeader, LeaderEventuallyKnown in { Main, Node };
