"""A loopback-only disconnect switch. TLS remains end to end between the test hosts."""
from contextlib import contextmanager
import select
import socket
import socketserver
import threading
from support import port


class Connection(socketserver.BaseRequestHandler):
    def handle(self):
        relay = self.server
        if relay.disconnected.is_set():
            return
        try:
            with socket.create_connection(("127.0.0.1", relay.target), timeout=3) as upstream:
                peer = self.request
                while not relay.disconnected.is_set() and not relay.closing.is_set():
                    ready, _, _ = select.select([upstream, peer], [], [], .2)
                    for source in ready:
                        chunk = source.recv(65536)
                        if not chunk:
                            return
                        direction = "to-node" if source is upstream else "to-hub"
                        rule = relay.rule
                        # Observe the receiver's committed effect, not any
                        # transport contents, then discard the pending reply.
                        if rule and rule[0] == direction and rule[1]():
                            relay.disconnected.set()
                            return
                        (peer if source is upstream else upstream).sendall(chunk)
        except OSError:
            # Expected while a foreground synthetic host is stopped.
            return


class Disconnect(socketserver.ThreadingTCPServer):
    def __init__(self):
        super().__init__(("127.0.0.1", 0), Connection)
        self.target = port()
        self.address = "wss://127.0.0.1:" + str(self.server_address[1])
        self.rule = None
        self.disconnected = threading.Event()
        self.closing = threading.Event()

    def cut_after(self, direction, committed):
        assert not self.disconnected.is_set() and self.rule is None
        assert direction in ("to-node", "to-hub")
        self.rule = direction, committed

    def reconnect(self):
        assert self.disconnected.is_set()
        self.rule = None
        self.disconnected.clear()


@contextmanager
def loopback():
    with Disconnect() as server:
        worker = threading.Thread(target=server.serve_forever, args=(.05,))
        worker.start()
        try:
            yield server
        finally:
            server.closing.set()
            server.shutdown()
            worker.join()
