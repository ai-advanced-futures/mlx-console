"""Runs mlx_lm.server on a private port.

mlx_lm.server keeps only 5 connections that wait for their turn, and macOS closes the
others. This file makes that line longer, so that many requests can come together.
"""

import socketserver

from mlx_lm.server import main

if __name__ == "__main__":
    socketserver.TCPServer.request_queue_size = 128
    main()
