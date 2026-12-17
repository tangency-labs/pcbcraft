"""Exercise a disposable Sensor node through the native preview's private test endpoints."""


def check(control):
    """Switch tool sets, move a footprint, undock and redock, then undo in the same session."""
    electronics, = [v["id"] for v in control.command("tab.view.list")["views"] if v["kind"] == "electronics"]
    control.command("tab.view.activate", {"id": electronics})
    for button, workspace in (("schematic", "schematic"), ("pcb", "board")):
        control.click("electronics:" + button)
        control.wait(lambda: control.guest("editor.inspect")["workspace"] == workspace, workspace)

    connection = control.guest_file.read_bytes()
    before = control.guest("project.inspect")
    board = before["project"]["board"]
    part = next(fp for fp in board["footprints"] if not fp["locked"])
    control.guest("engine.execute", {"command": "pcb.move_items", "params": {
        "board": board["id"], "items": {"footprints": [part["id"]]},
        "dx_nm": 250000, "dy_nm": 0, "expected_revision": before["revision"],
    }})
    edited = control.guest("project.inspect")
    assert edited["project"] != before["project"]
    for action, next_button in (("undock", "dock"), ("dock", "undock")):
        control.click("electronics:" + action)
        control.wait(lambda: control.handle("electronics:" + next_button), action + " response")
        assert connection == control.guest_file.read_bytes()
        assert control.guest("project.inspect")["project"] == edited["project"]
    control.click("appbar:undo")
    control.wait(lambda: control.guest("project.inspect")["project"] == before["project"], "Undo after docking")
    print("PCBcraft switched views and preserved edits and Undo across undock and redock.", flush=True)
