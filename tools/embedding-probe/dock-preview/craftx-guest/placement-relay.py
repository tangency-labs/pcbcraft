"""Relay positions from one packed board into its local SolidCraft preview."""
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from io import BytesIO
import json
import math
import os
from pathlib import Path
from zipfile import ZipFile

NM_PER_MM = 1_000_000
REFERENCE_FIELDS = ("reference_offset", "reference_text")


@dataclass
class Display:
    key: object
    component: int | None
    job: object = None
    ready: object = None


def reference_fields(row):
    return tuple(row.get(field) for field in REFERENCE_FIELDS)


def silk_drawings(drawings, layers):
    fields = ("id", "layer", "points", "arcs", "closed", "filled", "stroke_nm", "text")
    return tuple(tuple(row.get(key) for key in fields)
                 for row in sorted(drawings, key=lambda row: row["id"]) if row["layer"] in layers)


def route_geometry(board):
    """Compare native and inspected routes using geometry fields common to both."""
    fields = ("id", "layer", "start", "end", "center", "width_nm", "direction")
    return tuple(
        tuple(tuple(row.get(field) for field in fields) for row in sorted(board.get(kind, []), key=lambda row: row["id"]))
        for kind in ("tracks", "arc_tracks")
    )


def outline_geometry(drawings, layers):
    """Compare authored outline records without inspection-only fields."""
    return tuple(
        (row["id"], row["layer"], row["points"], row.get("closed", False), row.get("arcs", []))
        for row in sorted(drawings, key=lambda row: row["id"]) if row["layer"] in layers
    )


def stock_geometry(layout, poses, shapes, definitions):
    """Identify the outline and drilled inputs that affect the display substrate."""
    setup = layout.get("setup") or {}
    outline_layers = {row["id"] for row in setup.get("layers", []) if row["purpose"] == "outline"}
    graphics = layout.get("graphics", {})
    outline_layers.update(row["id"] for row in graphics.get("layers", []) if row["purpose"] == "outline")
    outline = outline_geometry(graphics.get("items", []), outline_layers)
    drilled = {}
    for key, row in shapes.items():
        path = f"library/footprints/{row.get('library')}/{row.get('definition')}.r{row.get('definition_revision')}.json"
        raw = definitions.get(path, b"{}")
        definition = json.loads(raw)
        if (any(pad.get("drill_nm") or pad.get("drill") for pad in definition.get("pads", []))
                or definition.get("non_plated_holes") or definition.get("mechanical_features")):
            drilled[key] = (row, poses[key], raw)
    return setup.get("stackup"), layout.get("outline"), outline, layout.get("vias", []), drilled


def packed_board(data):
    """Read positions and the definition records that make the seed bodies reusable."""
    with ZipFile(BytesIO(data)) as archive:
        project = json.loads(archive.read("project.json"))
        board, = project["boards"]
        layout = json.loads(archive.read(f"boards/{board['folder']}/board.json"))
        definitions = {
            name: archive.read(name) for name in archive.namelist()
            if name.startswith("library/footprints/") and name.endswith(".json")
        }
    footprints = {}
    shapes = {}
    references = {}
    for row in layout["footprints"]:
        row = row.copy()
        symbol = f"footprint-{row['id']}"
        footprints[symbol] = (row.pop("x_nm"), -row.pop("y_nm"), row.pop("rotation", 0))
        references[symbol] = reference_fields(row)
        for name in REFERENCE_FIELDS:
            row.pop(name, None)
        shapes[symbol] = row
    routing = (layout.get("setup"), route_geometry(layout))
    stock = stock_geometry(layout, footprints, shapes, definitions)
    graphics = layout.get("graphics", {})
    layers = (*(layout.get("setup") or {}).get("layers", []), *graphics.get("layers", []))
    silk_layers = {row["id"] for row in layers if row["purpose"] == "silkscreen" and row.get("side") == "front"}
    silk = (silk_layers, silk_drawings(graphics.get("items", []), silk_layers), references,
            layout.get("silkscreen"), footprints, shapes, definitions)
    return (project["id"], board["id"]), footprints, (shapes, definitions), routing, stock, silk


def stamp(stat):
    return stat.st_ino, stat.st_mtime_ns, stat.st_size


def update_status(path, status):
    """Publish the freshness state for the preview's native status line."""
    staging = path.with_suffix(".next")
    staging.write_text(status)
    staging.replace(path)


class Relay:
    status_suffix = {"pending": " · PCB updating", "blocked": " · PCB update failed", "current": ""}

    def __init__(self, control, bridge, assembly, proof, snapshot, source, occurrences):
        self.control = control
        self.bridge = bridge
        self.assembly = assembly
        self.proof = proof
        self.snapshot = snapshot
        self.occurrences = occurrences["footprints"]
        self.tools = Path(__file__).resolve().parent
        self.identity, self.base, self.shapes, copper, self.exact_stock, silk = packed_board(source.read_bytes())
        self.copper = Display(copper, occurrences["copper"])
        self.silk = Display(silk, occurrences["silkscreen"])
        self.displayed = self.base.copy()
        self.revision = None
        self.seen_stamp = None
        self.exact_stamp = None
        self.current = None
        self.stock = proof / "stock.sc"
        self.mesh_pool = ThreadPoolExecutor(max_workers=3, thread_name_prefix="craftx-mesh")
        self.stock_preview_component = None
        self.stock_preview_key = None
        self.stock_job = None
        self.stock_ready = None
        self.exchange = proof / "board.craftx"
        self.exact_input = proof / "exact-input.pc"
        self.document = control.host("document.revision")["document_id"]
        model, = [view for view in control.command("tab.view.list")["views"] if view["kind"] == "model"]
        self.model = model["id"]
        self.model_name = model["name"]
        self.status_value = "current"
        self.active = True
        self.status = proof / "placement-status"
        self.exact_pool = ThreadPoolExecutor(max_workers=1, thread_name_prefix="craftx-exact")
        self.exact_job = None
        self.exact_job_stamp = None
        self.failed_stamp = None
        self.exact_ready = None
        manifest, _ = bridge.read_exchange(self.exchange)
        self.exact_hash = manifest["content_hash"]
        self.applied_exact_revision = manifest["revision"]

    def resume(self):
        """Recover the managed components in a running preview after a relay restart."""
        components = self.control.command("component.list")["components"]
        frame, = [row for row in components if row["name"] == "PCB Frame"]
        owned = [row for row in components if any(
            occurrence["parent"] == frame["id"] for occurrence in row["occurrences"]
        )]

        def mesh_component(component_name, body_name):
            matches = [row["id"] for row in owned
                       if row["name"] == component_name and body_name in row["bodies"]]
            if len(matches) > 1:
                raise RuntimeError(f"Multiple managed {component_name} components in the PCB frame.")
            return next(iter(matches), None)

        self.copper.component = mesh_component("Copper mesh", self.assembly.COPPER_BODY)
        self.silk.component = mesh_component("Silkscreen mesh", self.assembly.SILK_BODY)
        self.stock_preview_component = mesh_component("Stock mesh", self.assembly.STOCK_BODY)
        self.active = set(self.occurrences.values()).issubset(
            occurrence["id"] for row in owned for occurrence in row["occurrences"]
        )
        self.displayed.clear()
        self.copper.key = None
        self.silk.key = None
        self.exact_stock = None
        self.exact_hash = None
        for state, suffix in self.status_suffix.items():
            if suffix and self.model_name.endswith(suffix):
                self.model_name = self.model_name.removesuffix(suffix)
                self.status_value = state
                break

    def close(self):
        self.mesh_pool.shutdown(wait=True)
        self.exact_pool.shutdown(wait=True)

    def focused(self):
        return self.control.host("document.revision")["document_id"] == self.document

    def set_status(self, value):
        """Mark the existing Model tab while the authoritative PCB reference is behind."""
        if value == self.status_value:
            return
        update_status(self.status, value)
        before = self.model_name + self.status_suffix[self.status_value]
        target = self.model_name + self.status_suffix[value]
        model = next((row for row in self.control.command("tab.view.list")["views"] if row["id"] == self.model), None)
        if model and model["name"] == before:
            self.control.host("engine.execute", {
                "command": "tab.view.rename", "params": {"id": self.model, "name": target},
                "allow_paths": [str(self.proof)],
            })
        self.status_value = value

    def batch(self, commands):
        reply = self.control.host("engine.batch", {
            "commands": commands, "param_check": "strict", "allow_paths": [str(self.proof)],
        })
        if reply.get("failed") or len(reply.get("results", [])) != len(commands):
            raise RuntimeError(f"SolidCraft placement batch failed: {reply}")
        return reply["results"]

    def pump_fast(self):
        """Apply the latest complete PCB snapshot without waiting for STEP export."""
        if stamp(self.snapshot.stat()) == self.seen_stamp:
            return self.revision
        with self.snapshot.open("rb") as stream:
            signature = stamp(os.fstat(stream.fileno()))
            data = stream.read()
        identity, poses, shapes, routing, stock, silk = packed_board(data)
        if identity != self.identity:
            return self.revision

        guest = self.control.guest("project.inspect")
        resolved = {
            row["id"]: (row["x_nm"], -row["y_nm"], row["rotation"])
            for row in guest["project"]["board"]["footprints"]
        }
        # The archive can lag the guest by one publication. Only acknowledge the same pose.
        inspected = next((board for board in guest["project"]["boards"] if board["id"] == identity[1]), None)
        if resolved != poses or inspected is None or route_geometry(inspected) != routing[1]:
            return self.revision
        if {row["id"]: reference_fields(row) for row in guest["project"]["board"]["footprints"]} != silk[2]:
            return self.revision
        layers = {row[1] for row in stock[2]}
        if stock[2] and outline_geometry(inspected.get("drawings", []), layers) != stock[2]:
            return self.revision
        if not self.focused():
            return self.revision

        compatible = shapes == self.shapes
        moves = []
        for key, occurrence in self.occurrences.items():
            if not self.active or not compatible or self.displayed.get(key) == poses[key]:
                continue
            x, y, angle = poses[key]
            ox, oy, original_angle = self.base[key]
            delta = angle - original_angle
            radians = math.radians(delta)
            sine, cosine = math.sin(radians), math.cos(radians)
            # Seed bodies are already in board coordinates. Rotate about their authored origin,
            # then translate that origin to the requested PCB position.
            target = [(x - cosine * ox + sine * oy) / NM_PER_MM,
                      (y - sine * ox - cosine * oy) / NM_PER_MM, 0]
            moves.append({"command": "occurrence.move", "params": {
                "occurrence": occurrence, "space": "local", "capture": False,
                "to": {"position": target, "axis": [0, 0, 1], "angle": f"{delta} deg"},
            }})
        if moves:
            results = self.batch(moves)
            if not all(result["pending"] and not result.get("reverted") for result in results):
                raise RuntimeError("SolidCraft did not apply the preview placements.")
            self.displayed = poses.copy()
        self.seen_stamp = signature
        self.current = (signature, data, compatible, routing, stock, silk)
        self.revision = guest["revision"]
        if signature != self.exact_stamp:
            self.set_status("pending")
        return self.revision

    def build_exact(self, signature, data, compatible, stock_key):
        """Build an exact revision and a separately staged mechanical link off the UI thread."""
        self.exact_input.write_bytes(data)
        manifest, _ = self.bridge.publish(
            self.exact_input, self.exchange, self.tools / "snapshot-tool",
            self.tools / "solidcraft-cli", self.tools / "visual-tool",
        )
        stage = self.proof / "stock-next.sc"
        stage.unlink(missing_ok=True)
        refresh_link = manifest["content_hash"] != self.exact_hash and (
            stock_key != self.exact_stock or not self.active or not compatible
        )
        if refresh_link:
            _, parts = self.bridge.read_exchange(self.exchange)
            self.assembly.build_stock(self.bridge, parts, self.tools / "solidcraft-cli", stage,
                                      full=not self.active or not compatible)
        return signature, compatible, manifest, stage, stock_key, refresh_link

    def pump_exact(self):
        """Consume one exact result and start the newest queued revision."""
        if self.exact_job and self.exact_job.done():
            completed, self.exact_job = self.exact_job, None
            try:
                self.exact_ready = completed.result()
            except Exception:
                self.failed_stamp = self.exact_job_stamp
                self.set_status("blocked")
                raise
        if self.exact_ready and self.focused():
            signature, compatible, manifest, stage, stock_key, refresh_link = self.exact_ready
            if signature != self.seen_stamp:
                stage.unlink(missing_ok=True)
                self.exact_ready = None
                return self.applied_exact_revision
            if refresh_link:
                if stage.exists():
                    stage.replace(self.stock)
                link, = [link for link in self.control.command("component.links")["links"]
                         if Path(link["file"]) == self.stock]
                steps = [{"command": "component.update_links", "params": {"component": link["component"]}}]
                falling_back = self.active and not compatible
                if falling_back:
                    occurrences = set(self.occurrences.values())
                    steps.extend(self.assembly.command("component.delete", component=row["id"])
                                 for row in self.control.command("component.list")["components"]
                                 if any(o["id"] in occurrences for o in row["occurrences"]))
                result, *_ = self.batch(steps)
                if result["failed"]:
                    raise RuntimeError(f"Exact PCB refresh failed: {result['failed']}")
                if falling_back:
                    self.active = False
            self.exact_hash = manifest["content_hash"]
            self.exact_stock = stock_key
            self.restore_exact_stock()
            self.exact_stamp = signature
            self.applied_exact_revision = manifest["revision"]
            self.exact_ready = None
            self.mark_current()
        if (self.current and not self.exact_job and not self.exact_ready
                and self.current[0] not in (self.exact_stamp, self.failed_stamp)):
            self.exact_job_stamp = self.current[0]
            self.exact_job = self.exact_pool.submit(self.build_exact, *self.current[:3], self.current[4])
        return self.applied_exact_revision

    def build_mesh(self, data, key, mode, name):
        """Stage a display mesh independently of the exact geometry worker."""
        source = self.proof / f"{name}-input.pc"
        stage = self.proof / f"{name}-next.obj"
        stage.unlink(missing_ok=True)
        source.write_bytes(data)
        present = self.assembly.build_mesh(source, stage, mode)
        return key, stage if present else None

    def replace_mesh(self, stage, old, name, body_name, color, extra=()):
        """Install a native display mesh and retire only the previous managed component."""
        if stage is None:
            if old is not None:
                self.batch([{"command": "component.delete", "params": {"component": old}}])
            return None

        step = self.assembly.insert_mesh(stage, name)
        inserted = self.control.host("engine.execute", {**step, "allow_paths": [str(self.proof)]})
        body, = inserted["bodies"]
        delete = lambda component: self.assembly.command("component.delete", component=component)
        steps = [delete(old)] if old is not None else []
        steps.extend(self.assembly.own_mesh(inserted["occurrence"], body, color))
        if body != body_name:
            steps.append(self.assembly.command("body.rename", body=body, name=body_name))
        steps.extend(extra)
        try:
            self.batch(steps)
        except RuntimeError:
            if self.focused():
                self.batch([delete(inserted["component"])])
            raise
        stage.unlink()
        return inserted["component"]

    def mark_current(self):
        if (self.current and self.seen_stamp == self.exact_stamp
                and self.copper.key == self.current[3] and self.silk.key == self.current[5]
                and stamp(self.snapshot.stat()) == self.seen_stamp):
            self.set_status("current")

    def pump_display(self, display, key, flag, filename, label, body, color):
        """Apply the latest display mesh for one independent artwork layer."""
        if display.job and display.job.done():
            finished, display.job = display.job, None
            display.ready = finished.result()
        if display.ready and self.focused():
            finished_key, stage = display.ready
            if finished_key == key:
                display.component = self.replace_mesh(stage, display.component, label, body, color)
                display.key = finished_key
                self.mark_current()
            elif stage is not None:
                stage.unlink(missing_ok=True)
            display.ready = None
        if not display.job and not display.ready and display.key != key:
            display.job = self.mesh_pool.submit(self.build_mesh, self.current[1], key, flag, filename)
        return self.revision if display.key == key else None

    def pump_copper(self):
        if self.current:
            return self.pump_display(self.copper, self.current[3], "--top-copper-mesh", "copper",
                                     "Copper mesh", self.assembly.COPPER_BODY, "#266244")
        return self.revision

    def pump_silk(self):
        if self.current:
            return self.pump_display(self.silk, self.current[5], "--silkscreen-mesh", "silkscreen",
                                     "Silkscreen mesh", self.assembly.SILK_BODY, self.assembly.SILK_COLOR)
        return self.revision

    def restore_exact_stock(self):
        """Return to the exact linked substrate once it matches the visible PCB revision."""
        if self.stock_preview_component is None:
            return
        self.batch([
            self.assembly.command("browser.visibility", visible=True, items=["Board substrate"]),
            self.assembly.command("component.delete", component=self.stock_preview_component),
        ])
        self.stock_preview_component = None
        self.stock_preview_key = None

    def pump_stock(self):
        """Show outline edits immediately while the exact CraftX solid is building."""
        if not self.current:
            return self.revision
        _, data, _, _, stock, _ = self.current
        if self.stock_job and self.stock_job.done():
            finished, self.stock_job = self.stock_job, None
            self.stock_ready = finished.result()
        if self.stock_ready and self.focused():
            finished_stock, stage = self.stock_ready
            self.stock_ready = None
            if finished_stock == stock and stock != self.exact_stock and stage is not None:
                hiding = self.assembly.command("browser.visibility", visible=False, items=["Board substrate"])
                self.stock_preview_component = self.replace_mesh(
                    stage, self.stock_preview_component, "Stock mesh", self.assembly.STOCK_BODY, "#0d5945", [hiding]
                )
                self.stock_preview_key = finished_stock
            elif stage is not None:
                stage.unlink(missing_ok=True)
        if stock == self.exact_stock and self.stock_preview_component is not None and self.focused():
            self.restore_exact_stock()
        if not self.stock_job and not self.stock_ready and stock not in (self.exact_stock, self.stock_preview_key):
            self.stock_job = self.mesh_pool.submit(self.build_mesh, data, stock, "--stock-mesh", "substrate")
        return self.revision if stock in (self.exact_stock, self.stock_preview_key) else None
