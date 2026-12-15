// Alternating Bit Protocol (Bartlett, Scantlebury, Wilkinson, 1969) — reliable,
// in-order delivery of a message stream over a link that loses and duplicates messages.
//
// The sender tags each frame with a one-bit sequence number and retransmits it until
// an ack carrying the same bit comes back; only then does it flip the bit and send the
// next message. The receiver passes a frame up only if it carries the bit it expects,
// then flips the expected bit. A frame with the other bit is a retransmission of a
// message it already delivered. Either way it acks with the frame's bit. One bit is
// enough because at most one message is unacknowledged and the link never reorders.
//
// Modelled: an application handing the sender three messages; a data channel and an
// ack channel that may each lose two messages and duplicate one; a retransmission timer
// that expires after every loss and may also expire once too early, before a slow ack.
// Not modelled: links that reorder messages, which break ABP (sliding-window protocols
// with larger sequence numbers handle them), and corrupted frames (checksums turn
// corruption into loss).
//
// Properties:
//   InOrderExactlyOnce — the receiver delivers the sender's messages in order, each
//                        exactly once: no duplicate, gap, or reordering.
//   AllDelivered       — every message handed to the sender is eventually delivered.
//
// Try breaking it (`party verify` finds each one):
//   - In Receiver, deliver every frame whatever its bit               → InOrderExactlyOnce
//   - In Receiver, ack with its expected bit, not the frame's         → AllDelivered
//   - In Sender, accept an ack whatever its bit                       → AllDelivered
//   - In Sender, do not retransmit when the timer expires             → AllDelivered
type tFrame = (bit: bool, value: int);

event eStart: (channel: machine, timer: machine, messages: seq[int]);
event eFrame: tFrame;
event eAck: bool;
event eStartTimer: bool;
event eLost: bool;
event eTimeout: bool;
// Announced at the protocol's boundary with the applications on either side.
event eSubmitted: int;
event eDelivered: int;

machine Sender {
  var channel: machine;
  var timer: machine;
  // Messages accepted from the application and not yet acknowledged, oldest first.
  var outbox: seq[int];
  var bit: bool;

  start state Init {
    on eStart do (cfg: (channel: machine, timer: machine, messages: seq[int])) {
      var m: int;
      channel = cfg.channel;
      timer = cfg.timer;
      outbox = cfg.messages;
      foreach (m in outbox) {
        announce eSubmitted, m;
      }
      goto Sending;
    }
  }

  // Entered once per message: at most one message is ever unacknowledged.
  state Sending {
    entry {
      if (sizeof(outbox) == 0) {
        goto Done;
      } else {
        Transmit();
      }
    }

    on eAck do (ackBit: bool) {
      // An ack with the other bit answers a duplicate of the previous frame.
      if (ackBit == bit) {
        outbox -= (0);
        bit = !bit;
        goto Sending;
      }
    }
    on eTimeout do (timedOutBit: bool) {
      // Timers are not cancelled, so an expiry may belong to an acknowledged frame.
      if (timedOutBit == bit) {
        Transmit();
      }
    }
  }

  state Done {
    // Duplicated acks and expiries of earlier frames can still arrive.
    ignore eAck, eTimeout;
  }

  fun Transmit() {
    send channel, eFrame, (bit = bit, value = outbox[0]);
    send timer, eStartTimer, bit;
  }
}

machine Receiver {
  var channel: machine;
  var expected: bool;

  start state Receiving {
    entry (ackChannel: machine) {
      channel = ackChannel;
    }

    on eFrame do (f: tFrame) {
      if (f.bit == expected) {
        announce eDelivered, f.value;
        expected = !expected;
      }
      // Ack duplicates too: the sender retransmits because the earlier ack was lost
      // or is still on its way.
      send channel, eAck, f.bit;
    }
  }
}

// A FIFO link that may lose or duplicate what it carries but never reorders it.
// Faults are bounded, so the protocol cannot be starved forever and every run ends.
machine LossyChannel {
  var dest: machine;
  var timer: machine;
  var lossesLeft: int;
  var duplicatesLeft: int;

  start state Forwarding {
    entry (cfg: (dest: machine, timer: machine, losses: int, duplicates: int)) {
      dest = cfg.dest;
      timer = cfg.timer;
      lossesLeft = cfg.losses;
      duplicatesLeft = cfg.duplicates;
    }

    on eFrame do (f: tFrame) {
      var copies: int;
      copies = CopiesToForward(f.bit);
      while (copies > 0) {
        send dest, eFrame, f;
        copies = copies - 1;
      }
    }
    on eAck do (ackBit: bool) {
      var copies: int;
      copies = CopiesToForward(ackBit);
      while (copies > 0) {
        send dest, eAck, ackBit;
        copies = copies - 1;
      }
    }
  }

  // 0 if the message is lost, 2 if it is duplicated, 1 otherwise.
  fun CopiesToForward(bit: bool): int {
    if (lossesLeft > 0 && $) {
      lossesLeft = lossesLeft - 1;
      send timer, eLost, bit;
      return 0;
    }
    if (duplicatesLeft > 0 && $) {
      duplicatesLeft = duplicatesLeft - 1;
      return 2;
    }
    return 1;
  }
}

// The sender's retransmission timer. The model has no clock, so instead of counting
// time the timer expires exactly when a real one would have to: after the frame or
// its ack was lost (the channel reports the loss). A timer that could fire at any
// moment would let a schedule retransmit forever without ever running the channels.
// A real timer also expires early when an ack is merely slow, so this one may do that
// too, a bounded number of times, which puts duplicate frames on the link.
machine RetransmitTimer {
  var sender: machine;
  var earlyLeft: int;

  start state Running {
    entry (cfg: (sender: machine, early: int)) {
      sender = cfg.sender;
      earlyLeft = cfg.early;
    }

    on eStartTimer do (bit: bool) {
      if (earlyLeft > 0 && $) {
        earlyLeft = earlyLeft - 1;
        send sender, eTimeout, bit;
      }
    }
    on eLost do (bit: bool) {
      send sender, eTimeout, bit;
    }
  }
}

spec InOrderExactlyOnce observes eSubmitted, eDelivered {
  var submitted: seq[int];
  var delivered: int;

  start state Checking {
    on eSubmitted do (value: int) {
      submitted += (sizeof(submitted), value);
    }
    on eDelivered do (value: int) {
      assert delivered < sizeof(submitted), format("delivered {0} again: every submitted message was already delivered", value);
      assert submitted[delivered] == value, format("delivered {0} where {1} was next", value, submitted[delivered]);
      delivered = delivered + 1;
    }
  }
}

spec AllDelivered observes eSubmitted, eDelivered {
  var undelivered: set[int];

  start cold state CaughtUp {
    on eSubmitted do (value: int) {
      undelivered += (value);
      goto Pending;
    }
    ignore eDelivered;
  }

  hot state Pending {
    on eSubmitted do (value: int) {
      undelivered += (value);
    }
    on eDelivered do (value: int) {
      undelivered -= (value);
      if (sizeof(undelivered) == 0) {
        goto CaughtUp;
      }
    }
  }
}

machine Main {
  start state Init {
    entry {
      var sender: machine;
      var timer: machine;
      var receiver: machine;
      var dataChannel: machine;
      var ackChannel: machine;
      var messages: seq[int];
      // Distinct values, so a duplicate or a gap shows in what is delivered.
      messages += (0, 1);
      messages += (1, 2);
      messages += (2, 3);
      sender = new Sender();
      timer = new RetransmitTimer((sender = sender, early = 1));
      ackChannel = new LossyChannel((dest = sender, timer = timer, losses = 2, duplicates = 1));
      receiver = new Receiver(ackChannel);
      dataChannel = new LossyChannel((dest = receiver, timer = timer, losses = 2, duplicates = 1));
      send sender, eStart, (channel = dataChannel, timer = timer, messages = messages);
    }
  }
}

test TestAlternatingBit [main = Main]: assert InOrderExactlyOnce, AllDelivered in { Main, Sender, Receiver, LossyChannel, RetransmitTimer };
