// Byzantine Generals (Lamport, Shostak & Pease, 1982) — agreement when some
// participants lie. A commander sends an order to its lieutenants, and traitors,
// possibly including the commander, may tell different generals different things.
//
// Oral Messages OM(1) tolerates one traitor among four generals:
//   Round 1: the commander sends its order to every lieutenant.
//   Round 2: every lieutenant relays the order it received to the other lieutenants.
//   Each lieutenant then decides by majority over the three values it holds: the order
//   it received directly, and the order each other lieutenant says it received.
// A lying lieutenant is outvoted by the two honest copies of a loyal commander's order.
// A lying commander cannot split the loyal lieutenants: they relay honestly, so they
// all hold the same three values and pick the same majority.
//
// Modelled: a commander and three lieutenants, at most one of them a traitor (chosen
// nondeterministically, possibly nobody), and traitors lying to each recipient
// independently.
// Not modelled: withheld or lost messages (OM assumes a missing message is detected by
// timeout and replaced by a default order), more traitors (OM(m) needs 3m + 1 generals
// and m + 1 rounds), and signed messages (SM(m)).
//
// Properties:
//   Agreement      — IC1: all loyal lieutenants obey the same order.
//   Validity       — IC2: if the commander is loyal, every loyal lieutenant obeys its order.
//   AllLoyalDecide — every loyal lieutenant eventually decides.
//
// Try breaking it (`party verify` finds each one):
//   - In Main, set `numLieutenants = 2`: three generals, one traitor          → Validity
//   - In Lieutenant.Decided, use only the direct order: `order = heard[this]` → Agreement
//   - In Majority, attack if any value says so: `if (attack > 0)`             → Validity or Agreement
//   - In Lieutenant.Deciding, skip relaying (`send p, eRelay, ...`)           → AllLoyalDecide
enum Order { Attack, Retreat }

event eLieutenants: set[machine];
event eOrder: Order;
event eRelay: (from: machine, order: Order);
// Generals cannot tell who is loyal; only the specs are told, so they know whose
// decisions the conditions constrain and what a loyal commander ordered.
event eLoyalCommander: Order;
event eLoyalLieutenant: machine;
event eDecided: (lieutenant: machine, order: Order);

fun AnyOrder(): Order {
  if ($) {
    return Attack;
  }
  return Retreat;
}

machine Commander {
  start state Commanding {
    entry (cfg: (lieutenants: set[machine], traitor: bool)) {
      var l: machine;
      var order: Order;
      // The battle plan itself is arbitrary: the protocol must work for either order.
      order = AnyOrder();
      if (!cfg.traitor) {
        announce eLoyalCommander, order;
      }
      foreach (l in cfg.lieutenants) {
        if (cfg.traitor) {
          order = AnyOrder();
        }
        send l, eOrder, order;
      }
    }
  }
}

// Without a strict majority, fall back to the default order, Retreat, as the paper does.
fun Majority(heard: map[machine, Order]): Order {
  var g: machine;
  var attack: int;
  foreach (g in keys(heard)) {
    if (heard[g] == Attack) {
      attack = attack + 1;
    }
  }
  if (attack * 2 > sizeof(heard)) {
    return Attack;
  }
  return Retreat;
}

machine Lieutenant {
  var traitor: bool;
  var peers: set[machine];
  // v_j in the paper: the order lieutenant j says the commander gave. This
  // lieutenant's own entry holds the order it received directly.
  var heard: map[machine, Order];

  start state Enlisting {
    entry (isTraitor: bool) {
      traitor = isTraitor;
      if (!traitor) {
        announce eLoyalLieutenant, this;
      }
    }

    on eLieutenants do (all: set[machine]) {
      peers = all;
      peers -= (this);
      goto Deciding;
    }
  }

  state Deciding {
    on eOrder do (order: Order) {
      var p: machine;
      var relayed: Order;
      foreach (p in peers) {
        relayed = order;
        if (traitor) {
          relayed = AnyOrder();
        }
        send p, eRelay, (from = this, order = relayed);
      }
      heard[this] = order;
      if (sizeof(heard) == sizeof(peers) + 1) {
        goto Decided;
      }
    }
    on eRelay do (r: (from: machine, order: Order)) {
      heard[r.from] = r.order;
      if (sizeof(heard) == sizeof(peers) + 1) {
        goto Decided;
      }
    }
  }

  state Decided {
    entry {
      // Nothing constrains a traitor's decision, so only loyal lieutenants report one.
      if (!traitor) {
        announce eDecided, (lieutenant = this, order = Majority(heard));
      }
    }
  }
}

// IC1: all loyal lieutenants obey the same order.
spec Agreement observes eDecided {
  var agreed: Order;

  start state NoneDecided {
    on eDecided do (d: (lieutenant: machine, order: Order)) {
      agreed = d.order;
      goto SomeDecided;
    }
  }

  state SomeDecided {
    on eDecided do (d: (lieutenant: machine, order: Order)) {
      assert d.order == agreed, format("loyal lieutenants disagree: one decided {0}, another {1}", agreed, d.order);
    }
  }
}

// IC2: if the commander is loyal, every loyal lieutenant obeys its order. A traitorous
// commander never announces itself, so the condition then holds vacuously.
spec Validity observes eLoyalCommander, eDecided {
  var commanded: Order;

  start state CommanderUnknown {
    on eLoyalCommander do (order: Order) {
      commanded = order;
      goto CommanderLoyal;
    }
    ignore eDecided;
  }

  state CommanderLoyal {
    on eDecided do (d: (lieutenant: machine, order: Order)) {
      assert d.order == commanded, format("the loyal commander ordered {0}, but a loyal lieutenant decided {1}", commanded, d.order);
    }
  }
}

spec AllLoyalDecide observes eLoyalLieutenant, eDecided {
  var loyal: set[machine];
  var decided: set[machine];

  // A decision needs a relay from every peer, and lieutenants enlist before relaying,
  // so `loyal` is complete before the first decision arrives.
  start hot state Deciding {
    on eLoyalLieutenant do (l: machine) {
      loyal += (l);
    }
    on eDecided do (d: (lieutenant: machine, order: Order)) {
      decided += (d.lieutenant);
      if (sizeof(decided) == sizeof(loyal)) {
        goto AllDecided;
      }
    }
  }

  cold state AllDecided {
  }
}

machine Main {
  start state Init {
    entry {
      var numLieutenants: int;
      var traitorId: int;
      var i: int;
      var l: machine;
      var lieutenants: set[machine];
      numLieutenants = 3;
      // At most one traitor: 0 is the commander, 1..numLieutenants that lieutenant,
      // and numLieutenants + 1 means everyone is loyal.
      traitorId = choose(numLieutenants + 2);
      i = 1;
      while (i <= numLieutenants) {
        lieutenants += (new Lieutenant(traitorId == i));
        i = i + 1;
      }
      foreach (l in lieutenants) {
        send l, eLieutenants, lieutenants;
      }
      new Commander((lieutenants = lieutenants, traitor = traitorId == 0));
    }
  }
}

test TestByzantineGenerals [main = Main]: assert Agreement, Validity, AllLoyalDecide in { Main, Commander, Lieutenant };
