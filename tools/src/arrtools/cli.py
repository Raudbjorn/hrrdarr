"""arrtools command line: every module registers its own subcommand."""

import argparse
import logging
import sys
from collections.abc import Sequence

from arrtools import config, inventory, pairing, plan

COMMANDS = (config, inventory, pairing, plan)


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="arrtools")
    sub = parser.add_subparsers(dest="command", required=True)
    for module in COMMANDS:
        module.register(sub)
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    logging.basicConfig(stream=sys.stderr, level=logging.INFO, format="%(asctime)s %(levelname)s %(message)s")
    args = build_parser().parse_args(argv)
    return args.handler(args)
