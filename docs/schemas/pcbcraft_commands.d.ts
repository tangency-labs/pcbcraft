// Generated from command-contracts.json by python scripts/generate_command_types.py. Do not edit.
// Command API version 5
// Payload signatures only. Check list_commands for availability in this session.
// Window commands need a live editor. Results without schemas are unknown.
// Interfaces need no index signature; fresh literals may include extra keys.
type OpenRecord<T extends object> = T | (T & Record<string, unknown>);

export interface CommandSignatures {
  "annotate.apply"(options: {
    "token": string;
  }): unknown;
  "annotate.preview"(options: {
    "expected_revision"?: number;
    "options"?: {
      "order"?: ("across_then_down" | "across_then_up" | "up_then_across" | "down_then_across");
      "origin"?: ("part_center" | "designator");
      "renumber_unlocked"?: boolean;
      "reset_duplicates"?: boolean;
      "sheets"?: Record<string, {
        "start"?: number;
        "suffix"?: string;
      }>;
    };
    "part_instances"?: Array<string>;
    "sheet"?: string;
  }): unknown;
  /** Window command. */
  "app.board_image"(options: {
    "action": ("render" | "cancel" | "preview");
    "view": number;
  }): unknown;
  /** Window command. */
  "app.compare_board"(options: {
    "path": string;
    "view": number;
  }): unknown;
  /** Window command. */
  "app.library_apply_local_footprint"(options: {
    "document": number;
    "expected_revision": number;
  }): unknown;
  /** Window command. */
  "app.library_apply_local_symbol"(options: {
    "document": number;
    "expected_revision": number;
  }): unknown;
  /** Window command. */
  "app.library_browse"(options: {
    "browser_width"?: number;
    "definition_revision"?: number;
    "fit"?: boolean;
    "item"?: string;
    "library"?: string;
    "pan_x"?: number;
    "pan_y"?: number;
    "preview"?: ("symbol" | "footprint");
    "preview_width"?: number;
    "query"?: string;
    "scope"?: ("sources" | "project");
    "source"?: string;
    "tree_action"?: ("expand_all" | "collapse_all");
    "type"?: number;
    "view": number;
    "zoom_percent"?: number;
  }): unknown;
  /** Window command. */
  "app.library_catalog_edit"(options: {
    "copy"?: boolean;
    "view": number;
  }): unknown;
  /** Window command. */
  "app.library_close"(options: {
    "discard"?: boolean;
    "document": number;
  }): unknown;
  /** Window command. */
  "app.library_copy"(options: {
    "document": number;
  }): unknown;
  /** Window command. */
  "app.library_delete_footprint"(options: {
    "phase"?: ("prepare" | "confirm" | "cancel");
    "token"?: string;
    "view": number;
  }): unknown;
  /** Window command. */
  "app.library_delete_part"(options: {
    "phase"?: ("prepare" | "confirm" | "cancel");
    "token"?: string;
    "view": number;
  }): unknown;
  /** Window command. */
  "app.library_delete_symbol"(options: {
    "phase"?: ("prepare" | "confirm" | "cancel");
    "token"?: string;
    "view": number;
  }): unknown;
  /** Window command. */
  "app.library_document_browse"(options: {
    "view": number;
  }): unknown;
  /** Window command. */
  "app.library_edit"(options: {
    "action": (OpenRecord<{
      "operation": ("insert" | "replace" | "replace_many" | "resize_rectangle" | "edit_pins" | "delete" | "transform" | "set_origin" | "duplicate" | "paste" | "array" | "circular_array" | "metadata" | "set_simulation_parameters" | "set_user_artwork" | "set_footprint_outline" | "set_footprint_fields" | "set_footprint_process" | "set_footprint_assets" | "set_footprint_pad_groups" | "set_footprint_rule_areas" | "set_mechanical_slots" | "generate_courtyard" | "generate_from_pin_table" | "undo" | "redo");
    }> & (({ "operation": "generate_courtyard" } & {
      "clearance_nm": number;
    }) | ({ "operation": "edit_pins" } & {
      "changes": Array<object>;
    }) | ({ "operation": "set_footprint_pad_groups" } & {
      "jumper_groups": Array<{
        "id": string;
        "pads": Array<string>;
      }>;
      "net_ties": Array<{
        "id": string;
        "pads": Array<string>;
      }>;
    }) | ({ "operation": "generate_from_pin_table" } & {
      "pins": Array<{
        "electrical_type": ("passive" | "input" | "output" | "bidirectional" | "power_in" | "power_out" | "unspecified" | "tri_state" | "open_collector" | "open_emitter" | "no_connect");
        "name"?: (string | null);
        "number": string;
        "side": ("left" | "right" | "top" | "bottom");
        "unit": string;
      }>;
    }) | { "operation": ("insert" | "replace" | "replace_many" | "resize_rectangle" | "delete" | "transform" | "set_origin" | "duplicate" | "paste" | "array" | "circular_array" | "metadata" | "set_simulation_parameters" | "set_user_artwork" | "set_footprint_outline" | "set_footprint_fields" | "set_footprint_process" | "set_footprint_assets" | "set_footprint_rule_areas" | "set_mechanical_slots" | "undo" | "redo") }));
    "document": number;
    "dry_run"?: boolean;
    "expected_revision": number;
  }): unknown;
  /** Window command. */
  "app.library_edit_selected"(options: {
    "kind": ("symbol" | "footprint");
    "view": number;
  }): unknown;
  /** Window command. */
  "app.library_focus"(options: {
    "document"?: number;
  }): unknown;
  /** Window command. */
  "app.library_fork_selected"(options: {
    "kind": ("symbol" | "footprint");
    "view": number;
  }): unknown;
  /** Window command. */
  "app.library_import_kicad_symbols"(options: {
    "dry_run"?: boolean;
    "path": string;
    "source": string;
    "symbols": Array<{
      "copy_as"?: string;
      "name": string;
    }>;
  }): unknown;
  /** Window command. */
  "app.library_import_model"(options: {
    "allow_older"?: boolean;
    "base_revision"?: number;
    "metadata": {
      "id"?: string;
      "license": string;
      "name": string;
      "origin_offset"?: {
        "x_nm": number;
        "y_nm": number;
        "z_nm": number;
      };
      "redistribution": ("allowed" | "not_allowed" | "unknown");
      "source": {
        "kind": string;
        "locator": string;
        "reference": string;
      };
      "up_axis"?: ("z" | "y");
    };
    "path": string;
    "source": string;
    "wait"?: boolean;
  }): unknown;
  /** Window command. */
  "app.library_new"(options: {
    "kind": ("symbol" | "footprint");
  }): unknown;
  /** Window command. */
  "app.library_open"(options: Record<string, never>): unknown;
  /** Window command. */
  "app.library_pin_remap"(options: ({
    "document": string;
    "expected_revision": string;
    "phase": ("preview" | "apply" | "cancel");
    "pins"?: Array<{
      "number": string;
      "object": string;
      "unit": string;
    }>;
    "token"?: string;
  } & ({
    "phase"?: "preview";
    "pins": Array<{
      "number": string;
      "object": string;
      "unit": string;
    }>;
    "token"?: never;
  } | {
    "phase"?: ("apply" | "cancel");
    "pins"?: never;
    "token": string;
  }))): unknown;
  /** Window command. */
  "app.library_publish"(options: {
    "allow_older"?: boolean;
    "copy"?: boolean;
    "document": number;
    "expected_revision": number;
    "source": string;
  }): unknown;
  /** Window command. */
  "app.library_save"(options: {
    "document": number;
    "export"?: boolean;
  }): unknown;
  /** Window command. */
  "app.library_source"(options: ({
    "action": ("new" | "add" | "refresh" | "relocate" | "remove" | "delete" | "export" | "git" | "cancel_git");
    "folder"?: string;
    "library_id"?: string;
    "license"?: string;
    "name"?: string;
    "origin"?: string;
    "path"?: string;
    "reference"?: string;
    "source"?: string;
    "view"?: number;
    "wait"?: boolean;
  } & ({
    "view": number;
  } | {
    "action": "refresh";
    "source": string;
  }))): unknown;
  /** Window command. */
  "app.library_verify_model_import"(options: Record<string, never>): unknown;
  /** Window command. */
  "app.library_view"(options: {
    "browser"?: boolean;
    "center"?: {
      "x_nm": number;
      "y_nm": number;
    };
    "definition"?: boolean;
    "document": number;
    "fit"?: boolean;
    "grid_spacing_nm"?: number;
    "properties"?: boolean;
    "ribbon_tab"?: ("draw" | "library" | "view");
    "selected"?: number;
    "selected_objects"?: Array<number>;
    "view"?: number;
    "zoom_percent"?: number;
  }): unknown;
  /** Window command. */
  "app.open_fabrication_package"(options: {
    "path": string;
    "view": number;
  }): unknown;
  /** Window command. */
  "app.part_edit"(options: {
    "document": number;
    "expected_revision": number;
    "record": object;
  }): unknown;
  /** Window command. */
  "app.part_focus"(options: {
    "document": number;
  }): unknown;
  /** Window command. */
  "app.part_history"(options: {
    "document": number;
    "expected_revision": number;
    "redo"?: boolean;
  }): unknown;
  /** Window command. */
  "app.part_new"(options: {
    "symbol"?: {
      "id": string;
      "library": string;
      "revision": number;
    };
  }): unknown;
  /** Window command. */
  "app.part_orderable"(options: {
    "part": {
      "id": string;
      "library": string;
      "revision": number;
    };
  }): unknown;
  /** Window command. */
  "app.part_pin_map"(options: ({
    "action": ("preview" | "apply" | "cancel");
    "document": number;
    "edit"?: {
      "new_pad": string;
      "old_pad": string;
      "package": string;
      "released": ("swap" | "unconnected");
      "terminal": string;
    };
    "expected_revision": number;
  } & ({
    "action"?: ("preview" | "apply");
    "edit": {
      "new_pad": string;
      "old_pad": string;
      "package": string;
      "released": ("swap" | "unconnected");
      "terminal": string;
    };
  } | {
    "action"?: "cancel";
    "edit"?: never;
  }))): unknown;
  /** Window command. */
  "app.part_reference"(options: {
    "document": number;
    "expected_revision": number;
    "field": ({
      "field": ("symbol" | "category" | "part");
      "package"?: never;
    } | {
      "field": ("footprint" | "new_package");
      "package": string;
    });
    "reference"?: {
      "id": string;
      "library": string;
      "revision": number;
    };
  }): unknown;
  /** Window command. */
  "app.set_fabrication_layer"(options: {
    "filename": string;
    "view": number;
    "visible": boolean;
  }): unknown;
  /** Window command. */
  "app.set_home"(options: {
    "shown": boolean;
  }): unknown;
  /** Window command. */
  "app.set_preferences"(options: {
    "auto_heal_wires"?: boolean;
    "autosave_minutes"?: (0 | 1 | 5 | 10);
    "board_grid_style"?: ("off" | "dots" | "lines");
    "board_grid_visible"?: boolean;
    "builtin_basic_components"?: boolean;
    "builtin_power"?: boolean;
    "builtin_simulation"?: boolean;
    "canvas_scheme"?: string;
    "canvas_scheme_colors"?: Record<string, string>;
    "canvas_scheme_import"?: string;
    "canvas_scheme_remove"?: string;
    "canvas_scheme_save"?: string;
    "grid_opacity_percent"?: number;
    "keep_wires_on_delete"?: boolean;
    "middle_drag_zoom"?: boolean;
    "panel_placement"?: ("window_edges" | "focused_pane");
    "panel_style"?: ("floating" | "compact");
    "placement_filter"?: {
      "category"?: (object | null);
      "enabled"?: boolean;
      "footprint"?: boolean;
      "manufacturer"?: boolean;
      "manufacturer_name"?: string;
      "package_name"?: string;
      "parameters"?: Array<object>;
    };
    "reverse_zoom"?: boolean;
    "right_drag_pan"?: boolean;
    "save_to_project_minutes"?: (0 | 1 | 5 | 10);
    "scale_percent"?: number;
    "schematic_canvas_color_dark"?: (string | null);
    "schematic_canvas_color_light"?: (string | null);
    "schematic_grid_outside_paper"?: boolean;
    "schematic_grid_visible"?: boolean;
    "schematic_paper_background"?: ("uniform" | "shaded" | "custom");
    "schematic_paper_color_dark"?: (string | null);
    "schematic_paper_color_light"?: (string | null);
    "scroll"?: ("zoom" | "pan");
    "selection_follow"?: ("off" | "both" | "secondary_follows_primary" | "primary_follows_secondary");
    "theme"?: ("system" | "dark" | "light");
    "theme_file"?: (string | null);
    "theme_import"?: string;
    "units"?: ("mil" | "mm");
    "zoom_around"?: ("pointer" | "center");
    "zoom_speed_percent"?: number;
  }): unknown;
  /** Window command. */
  "app.set_render_board"(options: {
    "board": string;
    "view": number;
  }): unknown;
  /** Window command. */
  "app.set_workspace"(options: {
    "placement"?: ("here" | "beside" | "window");
    "view"?: number;
    "workspace": ("schematic" | "board" | "symbol_editor" | "footprint_editor" | "library" | "manufacturing" | "render" | "simulate");
  }): unknown;
  /** Window command. */
  "app.update_pcb"(options: {
    "view": number;
  }): unknown;
  /** Window command. */
  "arrangement.create"(options: {
    "copy_of"?: number;
    "name": string;
    "single_view"?: boolean;
  }): unknown;
  /** Window command. */
  "arrangement.delete"(options: {
    "arrangement": number;
  }): unknown;
  /** Window command. */
  "arrangement.rename"(options: {
    "arrangement": number;
    "name": string;
  }): unknown;
  /** Window command. */
  "arrangement.select"(options: {
    "arrangement": number;
  }): unknown;
  "comment.add"(options: {
    "at"?: {
      "x_nm": number;
      "y_nm": number;
    };
    "author": string;
    "board"?: string;
    "expected_revision": number;
    "object"?: ({
      "arc"?: never;
      "footprint"?: never;
      "net"?: never;
      "pad"?: never;
      "pin"?: never;
      "symbol": string;
      "track"?: never;
      "via"?: never;
      "zone"?: never;
    } | {
      "arc"?: never;
      "footprint"?: never;
      "net"?: never;
      "pad"?: never;
      "pin": {
        "symbol": string;
        "terminal": string;
      };
      "symbol"?: never;
      "track"?: never;
      "via"?: never;
      "zone"?: never;
    } | {
      "arc"?: never;
      "footprint"?: never;
      "net": string;
      "pad"?: never;
      "pin"?: never;
      "symbol"?: never;
      "track"?: never;
      "via"?: never;
      "zone"?: never;
    } | {
      "arc"?: never;
      "footprint": string;
      "net"?: never;
      "pad"?: never;
      "pin"?: never;
      "symbol"?: never;
      "track"?: never;
      "via"?: never;
      "zone"?: never;
    } | {
      "arc"?: never;
      "footprint"?: never;
      "net"?: never;
      "pad": {
        "footprint": string;
        "pad": string;
      };
      "pin"?: never;
      "symbol"?: never;
      "track"?: never;
      "via"?: never;
      "zone"?: never;
    } | {
      "arc"?: never;
      "footprint"?: never;
      "net"?: never;
      "pad"?: never;
      "pin"?: never;
      "symbol"?: never;
      "track": string;
      "via"?: never;
      "zone"?: never;
    } | {
      "arc": string;
      "footprint"?: never;
      "net"?: never;
      "pad"?: never;
      "pin"?: never;
      "symbol"?: never;
      "track"?: never;
      "via"?: never;
      "zone"?: never;
    } | {
      "arc"?: never;
      "footprint"?: never;
      "net"?: never;
      "pad"?: never;
      "pin"?: never;
      "symbol"?: never;
      "track"?: never;
      "via": string;
      "zone"?: never;
    } | {
      "arc"?: never;
      "footprint"?: never;
      "net"?: never;
      "pad"?: never;
      "pin"?: never;
      "symbol"?: never;
      "track"?: never;
      "via"?: never;
      "zone": string;
    });
    "sheet"?: string;
    "text": string;
  }): unknown;
  "comment.delete"(options: {
    "comment": string;
    "expected_revision": number;
  }): unknown;
  "comment.list"(options: {
    "resolved"?: boolean;
  }): unknown;
  "comment.reply"(options: {
    "author": string;
    "comment": string;
    "expected_revision": number;
    "text": string;
  }): unknown;
  "comment.set_resolved"(options: {
    "comment": string;
    "expected_revision": number;
    "resolved": boolean;
  }): unknown;
  "decoupling.edit"(options: {
    "default_max_distance_nm"?: (number | null);
    "dry_run"?: boolean;
    "expected_revision": number;
    "remove"?: Array<string>;
    "ties"?: Array<{
      "capacitor": string;
      "max_distance_nm"?: (number | null);
      "part": string;
      "pins": Array<string>;
    }>;
  }): unknown;
  "decoupling.inspect"(options: {
    "board"?: string;
  }): unknown;
  "edit.redo"(options: Record<string, never>): unknown;
  "edit.undo"(options: Record<string, never>): unknown;
  "electrical_intent.inspect"(options: {
    "target": ({
      "address": {
        "net": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("schematic" | "board");
        };
      };
      "class"?: never;
      "kind": "net";
      "project"?: never;
    } | {
      "address"?: never;
      "class": string;
      "kind": "net_class";
      "project": string;
    });
    "version": 1;
  }): unknown;
  "electrical_intent.set"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "intent": {
      "allowed_temperature_rise"?: ({
        "unit": "K";
        "value": string;
      } | null);
      "maximum_continuous_current"?: ({
        "unit": "A";
        "value": string;
      } | null);
      "working_voltage"?: ({
        "basis": ("dc" | "peak_ac");
        "magnitude": {
          "unit": "V";
          "value": string;
        };
        "reference": ({
          "address"?: never;
          "kind": "earth";
        } | {
          "address": {
            "net": string;
            "project": string;
            "scope": {
              "id": string;
              "kind": ("schematic" | "board");
            };
          };
          "kind": "net";
        });
      } | null);
    };
    "target": ({
      "address": {
        "net": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("schematic" | "board");
        };
      };
      "class"?: never;
      "kind": "net";
      "project"?: never;
    } | {
      "address"?: never;
      "class": string;
      "kind": "net_class";
      "project": string;
    });
    "version": 1;
  }): unknown;
  /** Window command. */
  "file.abandon"(options: {
    "operation": number;
  }): unknown;
  /** Window command. */
  "file.archive_folder"(options: {
    "path": string;
    "trash_source"?: boolean;
  }): unknown;
  /** Window command. */
  "file.close"(options: Record<string, never>): unknown;
  /** Window command. */
  "file.close_easyeda_import_report"(options: Record<string, never>): unknown;
  /** Window command. */
  "file.close_import_report"(options: Record<string, never>): unknown;
  /** Window command. */
  "file.import_easyeda"(options: {
    "path": string;
  }): unknown;
  /** Window command. */
  "file.import_kicad"(options: {
    "board"?: string;
    "path": string;
  }): unknown;
  /** Window command. */
  "file.new_from_template"(options: {
    "name": string;
    "path": string;
  }): unknown;
  /** Window command. */
  "file.open"(options: {
    "path": string;
  }): unknown;
  /** Window command. */
  "file.open_example"(options: {
    "example": ("sensor-node" | "dual-led" | "stm32-led-controller");
  }): unknown;
  /** Window command. */
  "file.restore_local_version"(options: {
    "as_folder"?: boolean;
    "destination": string;
    "id": string;
  }): unknown;
  /** Window command. */
  "file.restore_version"(options: {
    "commit": string;
  }): unknown;
  /** Window command. */
  "file.save"(options: Record<string, never>): unknown;
  /** Window command. */
  "file.save_as"(options: {
    "format": ("folder" | "archive");
    "path": string;
  }): unknown;
  /** Window command. */
  "file.versions"(options: Record<string, never>): unknown;
  "library.apply_adoption"(options: {
    "expected_revision": number;
    "instances": Array<string>;
    "preview": string;
  }): unknown;
  "library.apply_local_footprint"(options: {
    "expected_revision": number;
    "item": object;
    "part_instance": string;
  }): unknown;
  "library.apply_local_symbol"(options: {
    "expected_revision": number;
    "instances": Array<string>;
    "item": object;
  }): unknown;
  "library.available_revisions"(options: Record<string, never>): unknown;
  "library.check"(options: {
    "documents": Record<string, string>;
    "item"?: object;
    "paste"?: {
      "area_ratio_min_per_mille"?: number;
      "coverage_max_ppm"?: number;
      "coverage_min_ppm"?: number;
      "exposed_pads"?: Record<string, Array<string>>;
      "stencil_thickness_nm"?: number;
    };
    "record"?: object;
    "severity"?: {
      "footprint.courtyard.enclosure"?: ("error" | "warning" | "info");
      "footprint.courtyard.missing"?: ("error" | "warning" | "info");
      "footprint.pin1.missing"?: ("error" | "warning" | "info");
      "hole.annular_ring.non_plated"?: ("error" | "warning" | "info");
      "package.pad.not_in_footprint"?: ("error" | "warning");
      "package.pad.repeated"?: ("error" | "warning");
      "package.pad.unaccounted"?: ("error" | "warning");
      "package.terminal.unmapped"?: ("error" | "warning");
      "pad.annular_ring.plated"?: ("error" | "warning" | "info");
      "pad.number.repeated"?: ("error" | "warning");
      "pad.paste.area_ratio"?: ("error" | "warning" | "info");
      "pad.silkscreen.overlap"?: ("error" | "warning" | "info");
      "paste.pad.coverage"?: ("error" | "warning" | "info");
      "symbol.contact.mixed"?: ("error" | "warning" | "info");
    };
    "stage"?: ("edit" | "publish" | "place");
  }): unknown;
  "library.check_land_pattern_deviation"(options: ({
    "definition"?: string;
    "definition_revision"?: number;
    "input": {
      "body_width"?: {
        "max_nm": number;
        "min_nm": number;
      };
      "density": ("a" | "b" | "c");
      "fabrication_tolerance_nm": number;
      "family": ("chip" | "gull_wing");
      "lead_span": {
        "max_nm": number;
        "min_nm": number;
      };
      "nominal_length_nm"?: number;
      "pin_count"?: number;
      "pitch_nm"?: number;
      "placement_tolerance_nm": number;
      "terminal_length": {
        "max_nm": number;
        "min_nm": number;
      };
      "terminal_width": {
        "max_nm": number;
        "min_nm": number;
      };
    };
    "item"?: object;
    "library"?: string;
    "tolerance_nm"?: number;
  } & ({
    "definition"?: never;
    "definition_revision"?: never;
    "item": object;
    "library"?: never;
  } | {
    "definition": string;
    "definition_revision": number;
    "item"?: never;
    "library": string;
  }))): unknown;
  "library.compare_parts"(options: {
    "candidates": Array<{
      "id": string;
      "kind": ("part" | "manufacturer_part");
      "library": string;
      "revision": number;
    }>;
    "present"?: Array<string>;
    "requirements"?: Record<string, ({
      "maximum"?: never;
      "minimum"?: never;
      "operator": ("exact" | "at_least" | "at_most");
      "value": ({
        "type": "quantity";
        "unit": string;
        "value": string;
      } | {
        "type": ("integer" | "choice" | "text" | "boolean");
        "unit"?: never;
        "value": unknown;
      });
      "values"?: never;
    } | {
      "maximum": ({
        "type": "quantity";
        "unit": string;
        "value": string;
      } | {
        "type": ("integer" | "choice" | "text" | "boolean");
        "unit"?: never;
        "value": unknown;
      });
      "minimum": ({
        "type": "quantity";
        "unit": string;
        "value": string;
      } | {
        "type": ("integer" | "choice" | "text" | "boolean");
        "unit"?: never;
        "value": unknown;
      });
      "operator": "range";
      "value"?: never;
      "values"?: never;
    } | {
      "maximum"?: never;
      "minimum"?: never;
      "operator": "one_of";
      "value"?: never;
      "values": Array<({
        "type": "quantity";
        "unit": string;
        "value": string;
      } | {
        "type": ("integer" | "choice" | "text" | "boolean");
        "unit"?: never;
        "value": unknown;
      })>;
    })>;
  }): unknown;
  "library.generate_land_pattern_footprint"(options: ({
    "footprint": {
      "body_length"?: {
        "max_nm": number;
        "min_nm": number;
      };
      "default_value"?: string;
      "id": string;
      "name": string;
      "reference_prefix"?: string;
    };
    "input"?: {
      "body_width"?: {
        "max_nm": number;
        "min_nm": number;
      };
      "density": ("a" | "b" | "c");
      "fabrication_tolerance_nm": number;
      "family": ("chip" | "gull_wing");
      "lead_span": {
        "max_nm": number;
        "min_nm": number;
      };
      "nominal_length_nm"?: number;
      "pin_count"?: number;
      "pitch_nm"?: number;
      "placement_tolerance_nm": number;
      "terminal_length": {
        "max_nm": number;
        "min_nm": number;
      };
      "terminal_width": {
        "max_nm": number;
        "min_nm": number;
      };
    };
    "preset"?: {
      "density": ("a" | "b" | "c");
      "fabrication_tolerance_nm": number;
      "id": string;
      "placement_tolerance_nm": number;
    };
  } & ({
    "input": {
      "body_width"?: {
        "max_nm": number;
        "min_nm": number;
      };
      "density": ("a" | "b" | "c");
      "fabrication_tolerance_nm": number;
      "family": ("chip" | "gull_wing");
      "lead_span": {
        "max_nm": number;
        "min_nm": number;
      };
      "nominal_length_nm"?: number;
      "pin_count"?: number;
      "pitch_nm"?: number;
      "placement_tolerance_nm": number;
      "terminal_length": {
        "max_nm": number;
        "min_nm": number;
      };
      "terminal_width": {
        "max_nm": number;
        "min_nm": number;
      };
    };
    "preset"?: never;
  } | {
    "input"?: never;
    "preset": {
      "density": ("a" | "b" | "c");
      "fabrication_tolerance_nm": number;
      "id": string;
      "placement_tolerance_nm": number;
    };
  }))): unknown;
  "library.generate_symbol_from_pin_table"(options: {
    "delimiter"?: ("auto" | "comma" | "tab" | "semicolon");
    "has_header"?: boolean;
    "mapping"?: {
      "electrical_type"?: number;
      "name"?: number;
      "number"?: (number | Array<number>);
      "number_separator"?: string;
      "side"?: number;
      "unit"?: number;
    };
    "text": string;
  }): unknown;
  "library.land_pattern_presets"(options: Record<string, never>): unknown;
  "library.lifecycle_assertion"(options: {
    "assertion": string;
    "assertion_revision": number;
    "library": string;
  }): unknown;
  "library.list_sources"(options: Record<string, never>): unknown;
  "library.load_source"(options: {
    "documents": Record<string, string>;
    "source": string;
  }): unknown;
  "library.parse_quantity"(options: {
    "quantity": ("resistance" | "capacitance" | "inductance" | "voltage" | "current" | "power" | "frequency" | "time" | "length" | "temperature" | "ratio");
    "value": string;
  }): unknown;
  "library.part_pin_map"(options: {
    "definition": string;
    "definition_revision": number;
    "library": string;
    "package": string;
  }): unknown;
  "library.prepare_category_publication"(options: {
    "base_revision"?: number;
    "category": object;
    "documents": Record<string, string>;
  }): unknown;
  "library.prepare_model_import"(options: {
    "allow_older"?: boolean;
    "base_revision"?: number;
    "documents": Record<string, string>;
    "metadata": {
      "id"?: string;
      "license": string;
      "name": string;
      "origin_offset"?: {
        "x_nm": number;
        "y_nm": number;
        "z_nm": number;
      };
      "redistribution": ("allowed" | "not_allowed" | "unknown");
      "source": {
        "kind": string;
        "locator": string;
        "reference": string;
      };
      "up_axis"?: ("z" | "y");
    };
    "step_base64": string;
  }): unknown;
  "library.prepare_part_publication"(options: {
    "allow_older"?: boolean;
    "base_revision"?: number;
    "copy"?: boolean;
    "documents": Record<string, string>;
    "record": object;
  }): unknown;
  "library.prepare_publication"(options: {
    "allow_older"?: boolean;
    "base_revision"?: number;
    "copy"?: boolean;
    "documents": Record<string, string>;
    "item": object;
  }): unknown;
  "library.preview_adoption"(options: {
    "expected_revision": number;
    "instances": Array<string>;
    "note_offset"?: number;
    "preview"?: string;
  }): unknown;
  "library.preview_bsdl"(options: {
    "footprints"?: Record<string, {
      "id": string;
      "library": string;
      "revision": number;
    }>;
    "text": string;
  }): unknown;
  "library.preview_footprint_revision"(options: {
    "board": string;
    "pad"?: string;
    "part_instance": string;
  }): unknown;
  "library.preview_local_footprint"(options: {
    "expected_revision"?: number;
    "item": object;
    "part_instance": string;
  }): unknown;
  "library.preview_local_symbol"(options: {
    "expected_revision"?: number;
    "instances": Array<string>;
    "item": object;
  }): unknown;
  "library.preview_pin_remap"(options: {
    "base_revision"?: string;
    "item": object;
    "pins": Array<{
      "number": string;
      "object": string;
      "unit": string;
    }>;
  }): unknown;
  "library.preview_pin_table"(options: {
    "delimiter"?: ("auto" | "comma" | "tab" | "semicolon");
    "has_header"?: boolean;
    "item"?: object;
    "mapping"?: {
      "electrical_type"?: number;
      "name"?: number;
      "number"?: (number | Array<number>);
      "number_separator"?: string;
      "side"?: number;
      "unit"?: number;
    };
    "text": string;
  }): unknown;
  "library.read_symbol"(options: {
    "definition"?: string;
    "definition_revision"?: number;
    "library"?: string;
    "symbol"?: string;
  }): unknown;
  "library.remove_source"(options: {
    "source": string;
  }): unknown;
  "library.resolve_part"(options: {
    "definition": string;
    "definition_revision": number;
    "library": string;
  }): unknown;
  "library.review_package_map"(options: ({
    "definition"?: string;
    "definition_revision"?: number;
    "library"?: string;
    "package"?: string;
    "record"?: object;
  } & ({
    "definition"?: never;
    "definition_revision"?: never;
    "library"?: never;
    "record": object;
  } | {
    "definition": string;
    "definition_revision": number;
    "library": string;
    "record"?: never;
  }))): unknown;
  "library.save_project_item"(options: {
    "draft": object;
    "expected_revision": number;
  }): unknown;
  "library.search"(options: {
    "include_older"?: boolean;
    "kind"?: ("symbol" | "footprint" | "category" | "part" | "manufacturer_part" | "model");
    "query"?: string;
  }): unknown;
  "library.where_used"(options: {
    "definition": string;
    "definition_revision": number;
    "kind": ("symbol" | "footprint" | "category" | "part" | "manufacturer_part" | "model");
    "library": string;
  }): unknown;
  "matching_groups.create"(options: {
    "board"?: string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "max_pair_skew_nm"?: (number | null);
    "members": Array<({
      "from"?: never;
      "kind": "net";
      "net": string;
      "pair"?: never;
      "to"?: never;
    } | {
      "from": {
        "footprint": string;
        "pad": string;
      };
      "kind": "path";
      "net"?: never;
      "pair"?: never;
      "to": {
        "footprint": string;
        "pad": string;
      };
    } | {
      "from"?: never;
      "kind": "pair";
      "net"?: never;
      "pair": string;
      "to"?: never;
    })>;
    "name": string;
    "reference"?: ({
      "from"?: never;
      "kind": "net";
      "net": string;
      "pair"?: never;
      "to"?: never;
    } | {
      "from": {
        "footprint": string;
        "pad": string;
      };
      "kind": "path";
      "net"?: never;
      "pair"?: never;
      "to": {
        "footprint": string;
        "pad": string;
      };
    } | {
      "from"?: never;
      "kind": "pair";
      "net"?: never;
      "pair": string;
      "to"?: never;
    } | null);
    "tolerance": ({
      "kind": "absolute";
      "length_nm": number;
    } | {
      "kind": "relative_to_reference";
      "length_nm": number;
    });
  }): unknown;
  "matching_groups.inspect"(options: {
    "board"?: string;
    "group"?: string;
  }): unknown;
  "matching_groups.remove"(options: {
    "board"?: string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "group": string;
  }): unknown;
  "matching_groups.update"(options: {
    "board"?: string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "group": string;
    "max_pair_skew_nm"?: (number | null);
    "members": Array<({
      "from"?: never;
      "kind": "net";
      "net": string;
      "pair"?: never;
      "to"?: never;
    } | {
      "from": {
        "footprint": string;
        "pad": string;
      };
      "kind": "path";
      "net"?: never;
      "pair"?: never;
      "to": {
        "footprint": string;
        "pad": string;
      };
    } | {
      "from"?: never;
      "kind": "pair";
      "net"?: never;
      "pair": string;
      "to"?: never;
    })>;
    "name": string;
    "reference"?: ({
      "from"?: never;
      "kind": "net";
      "net": string;
      "pair"?: never;
      "to"?: never;
    } | {
      "from": {
        "footprint": string;
        "pad": string;
      };
      "kind": "path";
      "net"?: never;
      "pair"?: never;
      "to": {
        "footprint": string;
        "pad": string;
      };
    } | {
      "from"?: never;
      "kind": "pair";
      "net"?: never;
      "pair": string;
      "to"?: never;
    } | null);
    "tolerance": ({
      "kind": "absolute";
      "length_nm": number;
    } | {
      "kind": "relative_to_reference";
      "length_nm": number;
    });
  }): unknown;
  "net_classes.create"(options: {
    "clearance_to"?: Record<string, number>;
    "expected_revision": number;
    "name": string;
    "rules": {
      "clearance_nm"?: number;
      "edge_clearance_nm"?: number;
      "max_plated_drill_nm"?: number;
      "max_plated_slot_width_nm"?: number;
      "max_via_diameter_nm"?: number;
      "max_via_drill_nm"?: number;
      "min_annular_ring_nm"?: number;
      "min_plated_drill_nm"?: number;
      "min_plated_slot_width_nm"?: number;
      "min_track_width_nm"?: number;
      "min_via_diameter_nm"?: number;
      "min_via_drill_nm"?: number;
      "preferred_track_width_nm"?: number;
      "preferred_via_diameter_nm"?: number;
      "preferred_via_drill_nm"?: number;
    };
    "thermal"?: {
      "connection"?: ("thermal" | "solid" | "none");
      "spoke_width_nm"?: number;
      "thermal_gap_nm"?: number;
    };
  }): unknown;
  "net_classes.inspect"(options: Record<string, never>): unknown;
  "net_classes.remove"(options: {
    "class": string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "rebind"?: string;
  }): unknown;
  "net_classes.resolve"(options: {
    "board"?: string;
    "classes": Array<string>;
    "other_classes"?: Array<string>;
  }): unknown;
  "net_classes.update"(options: {
    "class": string;
    "clearance_to"?: Record<string, number>;
    "expected_revision": number;
    "name": string;
    "rules": {
      "clearance_nm"?: number;
      "edge_clearance_nm"?: number;
      "max_plated_drill_nm"?: number;
      "max_plated_slot_width_nm"?: number;
      "max_via_diameter_nm"?: number;
      "max_via_drill_nm"?: number;
      "min_annular_ring_nm"?: number;
      "min_plated_drill_nm"?: number;
      "min_plated_slot_width_nm"?: number;
      "min_track_width_nm"?: number;
      "min_via_diameter_nm"?: number;
      "min_via_drill_nm"?: number;
      "preferred_track_width_nm"?: number;
      "preferred_via_diameter_nm"?: number;
      "preferred_via_drill_nm"?: number;
    };
    "thermal"?: {
      "connection"?: ("thermal" | "solid" | "none");
      "spoke_width_nm"?: number;
      "thermal_gap_nm"?: number;
    };
  }): unknown;
  "nets.create_pair"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "name": string;
    "negative": string;
    "pair": string;
    "positive": string;
  }): unknown;
  "nets.find_class_candidates"(options: {
    "expected_revision"?: number;
    "limit"?: number;
    "max_bytes"?: number;
    "name_offset"?: number;
    "offset"?: number;
    "pattern": string;
  }): unknown;
  "nets.inspect_appearance"(options: {
    "target": ({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    });
  }): unknown;
  "nets.inspect_classes"(options: {
    "target"?: ({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    });
  }): unknown;
  "nets.promote"(options: {
    "anchor": ({
      "kind"?: never;
      "label"?: never;
      "net_label"?: never;
      "object"?: never;
      "occurrence"?: never;
      "project"?: never;
      "scope"?: never;
      "sheet_pin"?: never;
      "symbol": string;
      "terminal": string;
    } | {
      "kind"?: never;
      "label"?: never;
      "net_label": string;
      "object"?: never;
      "occurrence"?: never;
      "project"?: never;
      "scope"?: never;
      "sheet_pin"?: never;
      "symbol"?: never;
      "terminal"?: never;
    } | {
      "kind"?: never;
      "label": string;
      "net_label"?: never;
      "object"?: never;
      "occurrence"?: never;
      "project"?: never;
      "scope"?: never;
      "sheet_pin"?: never;
      "symbol"?: never;
      "terminal"?: never;
    } | {
      "kind"?: never;
      "label"?: never;
      "net_label"?: never;
      "object"?: never;
      "occurrence"?: never;
      "project"?: never;
      "scope"?: never;
      "sheet_pin": string;
      "symbol"?: never;
      "terminal"?: never;
    } | {
      "kind": ("label" | "port" | "terminal");
      "label"?: never;
      "net_label"?: never;
      "object": number;
      "occurrence": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("board" | "schematic");
      };
      "sheet_pin"?: never;
      "symbol"?: never;
      "terminal": string;
    });
    "board"?: string;
    "expected_revision": number;
    "sheet"?: string;
  }): unknown;
  "nets.propose_pairs"(options: {
    "expected_revision": number;
    "negative_suffix"?: string;
    "positive_suffix"?: string;
  }): unknown;
  "nets.remove_pair"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "pair": string;
  }): unknown;
  "nets.resolve_ambiguity"(options: {
    "anchor": ({
      "kind"?: never;
      "label"?: never;
      "net_label"?: never;
      "object"?: never;
      "occurrence"?: never;
      "project"?: never;
      "scope"?: never;
      "sheet_pin"?: never;
      "symbol": string;
      "terminal": string;
    } | {
      "kind"?: never;
      "label"?: never;
      "net_label": string;
      "object"?: never;
      "occurrence"?: never;
      "project"?: never;
      "scope"?: never;
      "sheet_pin"?: never;
      "symbol"?: never;
      "terminal"?: never;
    } | {
      "kind"?: never;
      "label": string;
      "net_label"?: never;
      "object"?: never;
      "occurrence"?: never;
      "project"?: never;
      "scope"?: never;
      "sheet_pin"?: never;
      "symbol"?: never;
      "terminal"?: never;
    } | {
      "kind"?: never;
      "label"?: never;
      "net_label"?: never;
      "object"?: never;
      "occurrence"?: never;
      "project"?: never;
      "scope"?: never;
      "sheet_pin": string;
      "symbol"?: never;
      "terminal"?: never;
    } | {
      "kind": ("label" | "port" | "terminal");
      "label"?: never;
      "net_label"?: never;
      "object": number;
      "occurrence": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("board" | "schematic");
      };
      "sheet_pin"?: never;
      "symbol"?: never;
      "terminal": string;
    });
    "board"?: string;
    "expected_revision": number;
    "net": string;
    "sheet"?: string;
  }): unknown;
  "nets.set_appearance"(options: {
    "appearance": (null | {
      "clear"?: Array<("color" | "width_cp")>;
      "color"?: Array<number>;
      "width_cp"?: number;
    });
    "expected_revision": number;
    "target": ({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    });
  }): unknown;
  "nets.set_classes"(options: {
    "classes": Array<string>;
    "dry_run"?: boolean;
    "expected_revision": number;
    "target": ({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    });
  }): unknown;
  "nets.set_classes_bulk"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "targets": Array<{
      "classes": Array<string>;
      "target": ({
        "anchor"?: never;
        "kind": "persistent";
        "net": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("schematic" | "board");
        };
      } | {
        "anchor": {
          "kind": ("label" | "port" | "terminal");
          "object": number;
          "occurrence": string;
          "project": string;
          "scope": {
            "id": string;
            "kind": ("board" | "schematic");
          };
          "terminal": string;
        };
        "kind": "derived";
        "net"?: never;
        "project"?: never;
        "scope"?: never;
      });
    }>;
  }): unknown;
  "nets.set_properties"(options: {
    "changes": {
      "add_classes"?: Array<string>;
      "appearance"?: (null | {
        "clear"?: Array<("color" | "width_cp")>;
        "color"?: Array<number>;
        "width_cp"?: number;
      });
      "remove_classes"?: Array<string>;
    };
    "expected_revision": number;
    "targets": Array<({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    })>;
  }): unknown;
  "nets.sheet_overview"(options: {
    "sheet"?: string;
  }): unknown;
  "nets.update_pair"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "name": string;
    "negative": string;
    "pair": string;
    "positive": string;
    "reviewed"?: boolean;
  }): unknown;
  "parameter.list"(options: {
    "scope": ("project" | "sheet");
    "sheet"?: string;
  }): unknown;
  "parameter.resolve"(options: {
    "sheet"?: string;
    "text": string;
  }): unknown;
  "parameter.set"(options: {
    "expected_revision": number;
    "name": string;
    "rename"?: string;
    "scope": ("project" | "sheet");
    "sheet"?: string;
    "value"?: (string | null);
  }): unknown;
  "part.inspect_fields"(options: Record<string, never>): unknown;
  "part.set_fields"(options: {
    "dry_run"?: boolean;
    "edits": Array<{
      "alternates"?: Array<{
        "manufacturer": string;
        "mpn": string;
        "note"?: string;
      }>;
      "bom_parts"?: Array<{
        "datasheet"?: string;
        "description"?: string;
        "fields"?: Record<string, string>;
        "manufacturer"?: string;
        "mpn"?: string;
        "quantity": number;
        "value": string;
      }>;
      "component": string;
      "fields"?: Record<string, (null | {
        "name": string;
        "value": string;
      })>;
      "footprint"?: {
        "definition": string;
        "definition_revision": number;
        "library": string;
        "mapping": Record<string, (string | Array<string>)>;
        "unconnected_pads"?: Array<string>;
      };
      "reference"?: string;
      "tolerance"?: string;
      "value"?: string;
    }>;
    "expected_revision": number;
  }): unknown;
  "part.set_selection"(options: {
    "component": string;
    "expected_revision": number;
    "manufacturer"?: (null | {
      "id": string;
      "library": string;
      "revision": number;
    });
    "manufacturer_digest"?: string;
    "package"?: (string | null);
    "requirements"?: Record<string, ({
      "maximum"?: never;
      "minimum"?: never;
      "operator": ("exact" | "at_least" | "at_most");
      "value": {
        "type": ("quantity" | "integer" | "choice" | "text" | "boolean");
        "unit"?: string;
        "value": unknown;
      };
      "values"?: never;
    } | {
      "maximum": {
        "type": ("quantity" | "integer" | "choice" | "text" | "boolean");
        "unit"?: string;
        "value": unknown;
      };
      "minimum": {
        "type": ("quantity" | "integer" | "choice" | "text" | "boolean");
        "unit"?: string;
        "value": unknown;
      };
      "operator": "range";
      "value"?: never;
      "values"?: never;
    } | {
      "maximum"?: never;
      "minimum"?: never;
      "operator": "one_of";
      "value"?: never;
      "values": Array<{
        "type": ("quantity" | "integer" | "choice" | "text" | "boolean");
        "unit"?: string;
        "value": unknown;
      }>;
    })>;
  }): unknown;
  "part_groups.create"(options: {
    "expected_revision": number;
    "name": string;
  }): unknown;
  "part_groups.inspect"(options: Record<string, never>): unknown;
  "part_groups.remove"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "group": string;
    "rebind"?: string;
  }): unknown;
  "part_groups.update"(options: {
    "expected_revision": number;
    "group": string;
    "name": string;
  }): unknown;
  "part_instances.find_group_candidates"(options: {
    "field": string;
    "pattern": string;
  }): unknown;
  "part_instances.inspect_groups"(options: {
    "part_instance"?: string;
  }): unknown;
  "part_instances.set_groups"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "groups": Array<string>;
    "part_instance": string;
  }): unknown;
  "part_instances.set_groups_bulk"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "part_instances": Array<{
      "groups": Array<string>;
      "part_instance": string;
    }>;
  }): unknown;
  "part_instances.set_pin_function"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "function": (string | null);
    "target": {
      "part": string;
      "terminal": string;
    };
  }): unknown;
  "pcb.add_drawing"(options: {
    "arcs"?: Array<{
      "center": {
        "x_nm": number;
        "y_nm": number;
      };
      "direction": ("clockwise" | "counterclockwise");
      "edge": number;
    }>;
    "board"?: string;
    "closed": boolean;
    "code"?: {
      "content": string;
      "error_correction"?: ("low" | "medium" | "quartile" | "high");
      "inverted"?: boolean;
      "mirrored"?: boolean;
      "module_nm": number;
      "rotation_deg"?: (0 | 90 | 180 | 270);
      "symbology": "qr";
    };
    "expected_revision": number;
    "filled"?: boolean;
    "layer": string;
    "points": Array<{
      "x_nm": number;
      "y_nm": number;
    }>;
    "stroke_nm"?: number;
    "text"?: {
      "content": string;
      "height_nm": number;
      "horizontal": ("start" | "middle" | "end");
      "mirrored": boolean;
      "rotation_mdeg": number;
      "vertical": ("top" | "middle" | "bottom");
      "width_nm": number;
    };
  }): unknown;
  "pcb.add_relation"(options: {
    "board"?: string;
    "driving"?: boolean;
    "expected_revision": number;
    "relation": {
      "kind": ("horizontal" | "vertical" | "aligned" | "point_edge" | "gap" | "align_h" | "align_v");
      "label"?: ({
        "x_nm": number;
        "y_nm": number;
      } | null);
      "refs": Array<({
        "corner"?: never;
        "def"?: never;
        "fp"?: never;
        "pad"?: never;
        "rect"?: never;
        "side"?: never;
        "tag": "board.origin";
      } | {
        "corner"?: never;
        "def": ({
          "id": string;
          "library": string;
          "revision": number;
        } | {
          "id": "generic-through-hole-2";
          "library"?: never;
          "revision": 1;
        });
        "fp": number;
        "pad"?: never;
        "rect"?: never;
        "side"?: never;
        "tag": "fp.origin";
      } | {
        "corner"?: never;
        "def": ({
          "id": string;
          "library": string;
          "revision": number;
        } | {
          "id": "generic-through-hole-2";
          "library"?: never;
          "revision": 1;
        });
        "fp": number;
        "pad": string;
        "rect"?: never;
        "side"?: never;
        "tag": "pad.center";
      } | {
        "corner": ("ll" | "lr" | "ur" | "ul");
        "def": ({
          "id": string;
          "library": string;
          "revision": number;
        } | {
          "id": "generic-through-hole-2";
          "library"?: never;
          "revision": 1;
        });
        "fp": number;
        "pad": string;
        "rect"?: never;
        "side"?: never;
        "tag": "pad.corner";
      } | {
        "corner"?: never;
        "def": ({
          "id": string;
          "library": string;
          "revision": number;
        } | {
          "id": "generic-through-hole-2";
          "library"?: never;
          "revision": 1;
        });
        "fp": number;
        "pad": string;
        "rect"?: never;
        "side": ("left" | "right" | "top" | "bottom");
        "tag": "pad.edge";
      } | {
        "corner"?: never;
        "def": ({
          "id": string;
          "library": string;
          "revision": number;
        } | {
          "id": "generic-through-hole-2";
          "library"?: never;
          "revision": 1;
        });
        "fp": number;
        "pad"?: never;
        "rect": number;
        "side": ("left" | "right" | "top" | "bottom");
        "tag": "courtyard.edge";
      })>;
      "suppressed"?: boolean;
    };
  }): unknown;
  "pcb.add_tracks"(options: {
    "board"?: string;
    "corner_radius_nm"?: number;
    "dry_run"?: boolean;
    "expected_revision": number;
    "layer": string;
    "layer_changes"?: Array<{
      "at": number;
      "layer": string;
    }>;
    "merge_same_net"?: boolean;
    "points": Array<{
      "x_nm": number;
      "y_nm": number;
    }>;
    "remove_loops"?: boolean;
    "remove_vias"?: boolean;
    "replacements"?: Array<{
      "points": Array<{
        "x_nm": number;
        "y_nm": number;
      }>;
      "track": string;
    }>;
    "round_joints"?: boolean;
    "segment_widths_nm"?: Array<number>;
    "via_diameter_nm"?: number;
    "via_drill_nm"?: number;
    "via_moves"?: Array<{
      "at": {
        "x_nm": number;
        "y_nm": number;
      };
      "via": string;
    }>;
    "width_nm"?: number;
  }): unknown;
  "pcb.add_via"(options: {
    "at": {
      "x_nm": number;
      "y_nm": number;
    };
    "board"?: string;
    "expected_revision": number;
    "span"?: {
      "end": string;
      "start": string;
    };
    "target"?: ({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    });
    "via_diameter_nm"?: number;
    "via_drill_nm"?: number;
  }): unknown;
  "pcb.add_via_array"(options: {
    "board"?: string;
    "count": number;
    "expected_revision": number;
    "origin": {
      "x_nm": number;
      "y_nm": number;
    };
    "radius_nm"?: number;
    "span"?: {
      "end": string;
      "start": string;
    };
    "step"?: {
      "x_nm": number;
      "y_nm": number;
    };
    "via_diameter_nm": number;
    "via_drill_nm": number;
  }): unknown;
  "pcb.add_zone"(options: ({
    "board"?: string;
    "expected_revision": number;
    "holes"?: Array<Array<{
      "x_nm": number;
      "y_nm": number;
    }>>;
    "layer"?: string;
    "layers"?: Array<string>;
    "net"?: string;
    "options"?: {
      "clearance_nm"?: number;
      "connection": ("thermal" | "solid" | "none");
      "hatch"?: {
        "angle_mdeg"?: number;
        "gap_nm": number;
        "line_width_nm": number;
      };
      "min_island_area_nm2": number;
      "min_unconnected_island_area_nm2"?: number;
      "min_width_nm"?: (0 | number);
      "priority": number;
      "remove_unconnected_islands"?: boolean;
      "spoke_width_nm": number;
      "thermal_gap_nm": number;
    };
    "points": Array<{
      "x_nm": number;
      "y_nm": number;
    }>;
    "target"?: ({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    });
  } & ({
    "layer": string;
    "layers"?: never;
  } | {
    "layer"?: never;
    "layers": Array<string>;
  }))): unknown;
  "pcb.adopt_assembly_profile"(options: {
    "acceptance": string;
    "board": string;
    "expected_revision": number;
    "profile": string;
    "revision": (number | null);
  }): unknown;
  "pcb.align_footprints"(options: {
    "board"?: string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "footprints": Array<string>;
    "mode": ("left" | "right" | "top" | "bottom" | "center_x" | "center_y" | "distribute_x" | "distribute_y");
    "pitch_nm"?: number;
    "reference_footprint"?: string;
  }): unknown;
  "pcb.analyze_current_necks"(options: {
    "board"?: string;
  }): unknown;
  "pcb.analyze_track_capacity"(options: {
    "board"?: string;
    "current": {
      "unit": "A";
      "value": string;
    };
    "method"?: ({
      "chart_file"?: never;
      "name": "ipc2221_v1";
    } | {
      "chart_file": {
        "rise_k": string;
        "rows": Array<{
          "capacity_a": string;
          "layer_class": ("inner" | "outer");
          "thickness_nm": number;
          "width_nm": number;
        }>;
        "source": string;
      };
      "name": "ipc2152_v1";
    });
    "target": ({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    });
    "temperature_rise": {
      "unit": "K";
      "value": string;
    };
  }): unknown;
  "pcb.analyze_voltage_drop"(options: {
    "board"?: string;
    "loads": Array<{
      "current": {
        "unit": "A";
        "value": string;
      };
      "target": {
        "footprint": string;
        "pad": string;
      };
    }>;
    "max_drop"?: {
      "unit": "V";
      "value": string;
    };
    "source": {
      "footprint": string;
      "pad": string;
    };
    "source_voltage"?: {
      "unit": "V";
      "value": string;
    };
    "target": ({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    });
    "temperature_rise": {
      "unit": "K";
      "value": string;
    };
  }): unknown;
  "pcb.apply_footprint_revision"(options: {
    "acceptance": string;
    "board": string;
    "expected_revision": number;
    "mapping": Record<string, (string | Array<string>)>;
    "part_instance": string;
    "unconnected_pads"?: Array<string>;
  }): unknown;
  "pcb.apply_footprint_revisions"(options: {
    "board": string;
    "expected_revision": number;
    "updates": Array<{
      "acceptance": string;
      "mapping": Record<string, (string | Array<string>)>;
      "part_instance": string;
      "unconnected_pads"?: Array<string>;
    }>;
  }): unknown;
  "pcb.apply_plane_zone"(options: {
    "acceptance": string;
    "board": string;
    "expected_revision": number;
    "layer": string;
    "net"?: string;
    "options"?: {
      "clearance_nm"?: number;
      "connection": ("thermal" | "solid" | "none");
      "hatch"?: {
        "angle_mdeg"?: number;
        "gap_nm": number;
        "line_width_nm": number;
      };
      "min_island_area_nm2": number;
      "min_unconnected_island_area_nm2"?: number;
      "min_width_nm"?: (0 | number);
      "priority": number;
      "remove_unconnected_islands"?: boolean;
      "spoke_width_nm": number;
      "thermal_gap_nm": number;
    };
    "pullback_nm"?: number;
    "tie_to_outline"?: boolean;
  }): unknown;
  "pcb.apply_reference_rename"(options: {
    "board": string;
    "expected_revision": number;
    "token": string;
  }): unknown;
  "pcb.apply_relation_preview"(options: {
    "accept_loss": Array<string>;
    "confirm_remaps": Array<string>;
    "expected_revision": number;
    "token": string;
  }): unknown;
  "pcb.apply_update"(options: {
    "accept_loss"?: Array<string>;
    "board"?: string;
    "confirm_remaps"?: Array<string>;
    "confirm_removals"?: boolean;
    "exclude_changes"?: Array<number>;
    "expected_revision": number;
    "plan_token": string;
  }): unknown;
  "pcb.arrange_on_circle"(options: {
    "board"?: string;
    "center": {
      "x_nm": number;
      "y_nm": number;
    };
    "clockwise"?: boolean;
    "dry_run"?: boolean;
    "expected_revision": number;
    "facing"?: ("keep" | "center" | "outward");
    "footprints": Array<string>;
    "order"?: ("given" | "reference" | "current");
    "radius_nm": number;
    "rotation"?: number;
    "start_mdeg"?: number;
    "step_mdeg"?: number;
  }): unknown;
  "pcb.assign_footprint"(options: {
    "board"?: string;
    "component": string;
    "definition": string;
    "definition_revision": number;
    "expected_revision": number;
    "library": string;
    "mapping": Record<string, (string | Array<string>)>;
    "unconnected_pads"?: Array<string>;
  }): unknown;
  "pcb.board_mass"(options: {
    "board"?: string;
    "laminate_density_kg_m3"?: number;
    "variant"?: (null | string);
  }): unknown;
  "pcb.board_statistics"(options: {
    "board"?: string;
    "format"?: ("csv" | "json");
  }): unknown;
  "pcb.calculate_impedance"(options: ({
    "board"?: string;
    "cover_dk_millionths"?: number;
    "cover_height_nm"?: number;
    "cross_section"?: {
      "cover"?: ("uncoated" | {
        "coated": {
          "dk_millionths": number;
          "dk_source": ("request" | "stackup_mask");
          "height_nm": number;
          "height_source": ("request" | "stackup_mask");
        };
      });
      "dk_millionths": number;
      "reference_spans": Array<{
        "dielectric_thickness_nm": number;
        "side": ("front" | "back");
      }>;
      "signal_copper_thickness_nm": number;
      "topology": ("surface_microstrip" | "symmetric_stripline" | "asymmetric_stripline" | "edge_coupled_microstrip" | "edge_coupled_stripline");
    };
    "gap_nm"?: number;
    "mode": ("forward" | "inverse_width" | "inverse_gap");
    "model"?: string;
    "reference_layers"?: Array<string>;
    "selector"?: {
      "axis"?: ("x" | "y" | "z");
      "basis"?: ("typical" | "minimum" | "maximum" | "measured");
      "frequency_hz"?: number;
      "method"?: string;
      "report_index"?: number;
      "value_kind"?: ("test" | "design");
    };
    "signal_layer"?: string;
    "target_z0_milliohm"?: number;
    "target_zdiff_milliohm"?: number;
    "topology"?: ("surface_microstrip" | "embedded_microstrip" | "symmetric_stripline" | "asymmetric_stripline" | "edge_coupled_microstrip" | "edge_coupled_stripline");
    "uncoated"?: boolean;
    "width_nm"?: number;
  } & ({
    "cover_dk_millionths"?: never;
    "cover_height_nm"?: never;
    "cross_section": {
      "cover"?: ("uncoated" | {
        "coated": {
          "dk_millionths": number;
          "dk_source": ("request" | "stackup_mask");
          "height_nm": number;
          "height_source": ("request" | "stackup_mask");
        };
      });
      "dk_millionths": number;
      "reference_spans": Array<{
        "dielectric_thickness_nm": number;
        "side": ("front" | "back");
      }>;
      "signal_copper_thickness_nm": number;
      "topology": ("surface_microstrip" | "symmetric_stripline" | "asymmetric_stripline" | "edge_coupled_microstrip" | "edge_coupled_stripline");
    };
    "reference_layers"?: never;
    "selector"?: never;
    "signal_layer"?: never;
    "topology"?: never;
    "uncoated"?: never;
  } | {
    "cross_section"?: never;
    "reference_layers": Array<string>;
    "signal_layer": string;
    "topology": ("surface_microstrip" | "embedded_microstrip" | "symmetric_stripline" | "asymmetric_stripline" | "edge_coupled_microstrip" | "edge_coupled_stripline");
  }))): unknown;
  "pcb.cancel_board_setup_preview"(options: {
    "board"?: string;
    "plan_token": string;
  }): unknown;
  "pcb.cancel_relation_preview"(options: {
    "token": string;
  }): unknown;
  "pcb.cancel_update"(options: {
    "plan_token": string;
  }): unknown;
  "pcb.census"(options: {
    "board"?: string;
  }): unknown;
  "pcb.check_assembly"(options: {
    "board"?: string;
  }): unknown;
  "pcb.check_capability"(options: {
    "board"?: string;
    "profile": OpenRecord<{
      "constraints": unknown;
      "format": unknown;
      "id": unknown;
      "name": unknown;
      "provenance": unknown;
      "revision": unknown;
      "units": unknown;
      "version_date": unknown;
    }>;
  }): unknown;
  "pcb.check_design"(options: {
    "after"?: string;
    "board"?: string;
    "clearance_nm"?: number;
    "edge_clearance_nm"?: number;
    "fabrication_profile"?: OpenRecord<{
      "constraints": unknown;
      "format": unknown;
      "id": unknown;
      "name": unknown;
      "provenance": unknown;
      "revision": unknown;
      "units": unknown;
      "version_date": unknown;
    }>;
    "fingerprint"?: string;
    "hole_to_copper_nm"?: number;
    "hole_to_hole_nm"?: number;
    "kinds"?: Array<("zone_net_unavailable" | "zone_disconnected" | "thermal_spokes" | "zone_fill_unavailable" | "zone_fabrication" | "net_class_conflict" | "via_net_unresolved" | "unsupported_net_classes" | "unsupported_geometry" | "short" | "clearance" | "track_width" | "via_diameter" | "via_drill" | "plated_drill" | "plated_slot_width" | "non_plated_drill" | "non_plated_slot_width" | "annular_ring" | "hole_to_hole" | "hole_to_copper" | "unconnected" | "unconnected_unavailable" | "no_outline" | "ambiguous_outline" | "outside_board" | "edge_clearance" | "courtyard_overlap" | "silkscreen_clearance" | "silkscreen_unavailable" | "solder_mask_bridge" | "mask_sliver" | "mask_sliver_unavailable" | "parallel_run" | "parallel_run_unavailable" | "decoupling_distance" | "decoupling_unavailable" | "matching_group_length" | "matching_group_pair_skew" | "matching_group_unchecked" | "rule_area" | "jumper_nets")>;
    "limit"?: number;
    "max_non_plated_drill_nm"?: number;
    "max_non_plated_slot_width_nm"?: number;
    "max_plated_drill_nm"?: number;
    "max_plated_slot_width_nm"?: number;
    "max_via_diameter_nm"?: number;
    "max_via_drill_nm"?: number;
    "min_annular_ring_nm"?: number;
    "min_mask_sliver_nm"?: number;
    "min_non_plated_drill_nm"?: number;
    "min_non_plated_slot_width_nm"?: number;
    "min_plated_drill_nm"?: number;
    "min_plated_slot_width_nm"?: number;
    "min_track_width_nm"?: number;
    "min_via_diameter_nm"?: number;
    "min_via_drill_nm"?: number;
    "nets"?: Array<string>;
    "offset"?: number;
    "severities"?: Array<("error" | "warning")>;
  }): unknown;
  "pcb.check_fabrication_connectivity"(options: ({
    "board"?: string;
    "files"?: Array<{
      "contents": string;
      "name": string;
    }>;
    "package"?: string;
  } & ({
    "files"?: never;
    "package": string;
  } | {
    "files": Array<{
      "contents": string;
      "name": string;
    }>;
    "package"?: never;
  }))): unknown;
  "pcb.check_heights"(options: {
    "area"?: {
      "max": {
        "x_nm": number;
        "y_nm": number;
      };
      "min": {
        "x_nm": number;
        "y_nm": number;
      };
    };
    "board"?: string;
    "group"?: string;
    "heights": Record<string, number>;
    "max_nm": number;
    "side"?: ("front" | "back");
  }): unknown;
  "pcb.check_output_origins"(options: ({
    "board"?: string;
    "outputs"?: Array<{
      "name": string;
      "origin"?: ({
        "at"?: {
          "x_nm"?: number;
          "y_nm"?: number;
        };
        "axes"?: ("x_right_y_up" | "x_right_y_down" | null);
        "bottom_side"?: ("viewed_from_top" | "viewed_from_bottom" | null);
        "kind"?: ("board_origin" | "placement_origin" | "drill_origin" | "absolute");
        "units"?: ("mm" | "in" | "ten_thousandth_inch" | null);
      } | null);
    }>;
    "package"?: string;
    "package_name"?: string;
    "recipe"?: string;
  } & ({
    "package": string;
  } | {
    "recipe": string;
  } | {
    "outputs": Array<{
      "name": string;
      "origin"?: ({
        "at"?: {
          "x_nm"?: number;
          "y_nm"?: number;
        };
        "axes"?: ("x_right_y_up" | "x_right_y_down" | null);
        "bottom_side"?: ("viewed_from_top" | "viewed_from_bottom" | null);
        "kind"?: ("board_origin" | "placement_origin" | "drill_origin" | "absolute");
        "units"?: ("mm" | "in" | "ten_thousandth_inch" | null);
      } | null);
    }>;
  }))): unknown;
  "pcb.check_reference_copper"(options: ({
    "board": string;
    "expected_revision": number;
    "maximum_return_via_distance_nm"?: number;
    "method"?: "zone_fill";
    "minimum_edge_margin_nm"?: number;
    "profile"?: string;
    "references"?: ({
      "above"?: {
        "layer": string;
        "net": string;
      };
      "below"?: {
        "layer": string;
        "net": string;
      };
    } & ({
      "above": {
        "layer": string;
        "net": string;
      };
    } | {
      "below": {
        "layer": string;
        "net": string;
      };
    }));
    "track": string;
  } & ({
    "profile": string;
    "references"?: never;
  } | {
    "profile"?: never;
    "references": ({
      "above"?: {
        "layer": string;
        "net": string;
      };
      "below"?: {
        "layer": string;
        "net": string;
      };
    } & ({
      "above": {
        "layer": string;
        "net": string;
      };
    } | {
      "below": {
        "layer": string;
        "net": string;
      };
    }));
  } | {
    "maximum_return_via_distance_nm": number;
    "profile"?: never;
    "references"?: never;
  }))): unknown;
  "pcb.choose_test_points"(options: {
    "board"?: string;
    "dry_run"?: boolean;
    "edge_clearance_nm"?: number;
    "expected_revision": number;
    "land_nm": number;
    "nets"?: Array<string>;
    "part_clearance_nm"?: number;
    "per_net"?: number;
    "purpose": ("assembly" | "fabrication");
    "side": ("top" | "bottom");
    "spacing_nm": number;
  }): unknown;
  "pcb.circular_guides"(options: {
    "board": string;
  }): unknown;
  "pcb.copy"(options: {
    "board"?: string;
    "expected_revision": number;
    "items": {
      "arcs"?: Array<string>;
      "drawings"?: Array<string>;
      "footprints"?: Array<string>;
      "tracks"?: Array<string>;
      "vias"?: Array<string>;
      "zones"?: Array<string>;
    };
  }): unknown;
  "pcb.copy_block_layout"(options: {
    "anchor"?: string;
    "board"?: string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "items": {
      "arcs"?: Array<string>;
      "footprints": Array<string>;
      "tracks"?: Array<string>;
      "vias"?: Array<string>;
    };
    "replace_routing"?: boolean;
    "targets": Array<{
      "at"?: {
        "x_nm": number;
        "y_nm": number;
      };
      "parts": Array<{
        "source": string;
        "source_reference"?: string;
        "target": string;
        "target_reference"?: string;
      }>;
      "rotation"?: (0 | 90 | 180 | 270);
    }>;
  }): unknown;
  "pcb.copy_zone"(options: {
    "board"?: string;
    "expected_revision": number;
    "layers": Array<string>;
    "zone": string;
  }): unknown;
  "pcb.create_board"(options: {
    "expected_revision": number;
    "name"?: string;
    "setup"?: {
      "layers": Array<{
        "id": string;
        "name": string;
        "purpose": ("copper" | "mask" | "paste" | "silkscreen" | "adhesive" | "fabrication" | "courtyard" | "outline" | "mechanical" | "user");
        "side"?: ("front" | "back");
      }>;
      "materials"?: Array<{
        "cte"?: Array<{
          "axis"?: ("x" | "y" | "z");
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "cte_ppb_per_k": number;
          "from_milli_c"?: number;
          "method"?: string;
          "region"?: ("below_tg" | "above_tg");
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "to_milli_c"?: number;
        }>;
        "cti"?: Array<({
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "cti_v"?: number;
          "material_group"?: ("I" | "II" | "IIIa" | "IIIb");
          "method"?: string;
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
        } & ({
          "cti_v": number;
        } | {
          "material_group": ("I" | "II" | "IIIa" | "IIIb");
        }))>;
        "dielectric"?: Array<({
          "axis"?: ("x" | "y" | "z");
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "df_millionths"?: number;
          "dk_millionths"?: number;
          "frequency_hz"?: number;
          "glass_construction"?: string;
          "method"?: string;
          "resin_content_ppm"?: number;
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "specimen_thickness_nm"?: number;
          "temperature_milli_c"?: number;
          "value_kind"?: ("test" | "design");
        } & ({
          "dk_millionths": number;
        } | {
          "df_millionths": number;
        }))>;
        "dielectric_strength"?: Array<{
          "axis"?: ("x" | "y" | "z");
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "breakdown_v": number;
          "method"?: string;
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "specimen_thickness_nm": number;
        }>;
        "family"?: string;
        "id": string;
        "manufacturer"?: string;
        "name": string;
        "product"?: string;
        "revision": number;
        "source"?: {
          "document": string;
          "locator"?: string;
          "revision"?: string;
        };
        "tg"?: Array<{
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "method": ("dsc" | "tma" | "dma");
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "temperature_milli_c": number;
          "test_standard"?: string;
        }>;
        "thermal_conductivity"?: Array<{
          "axis"?: ("x" | "y" | "z");
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "conductivity_mw_per_m_k": number;
          "method"?: string;
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "temperature_milli_c"?: number;
        }>;
      }>;
      "stackup": {
        "back_solder_mask"?: {
          "df_millionths"?: number;
          "dk_millionths": number;
          "material"?: string;
          "source"?: {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "thickness_nm": number;
        };
        "declared_minimum_thickness_nm"?: number;
        "finished_thickness_nm"?: number;
        "finished_thickness_tolerance_nm"?: number;
        "front_solder_mask"?: {
          "df_millionths"?: number;
          "dk_millionths": number;
          "material"?: string;
          "source"?: {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "thickness_nm": number;
        };
        "id": string;
        "layer_groups"?: Array<{
          "id": string;
          "layers": Array<string>;
          "name": string;
        }>;
        "strata": Array<({
          "base_copper"?: {
            "thickness_nm"?: number;
            "weight_milli_oz"?: number;
          };
          "construction"?: never;
          "id"?: never;
          "kind": "copper";
          "layer": string;
          "material"?: never;
          "role"?: ("signal" | "plane" | "mixed");
          "thickness_basis"?: ("nominal" | "minimum");
          "thickness_nm"?: number;
          "thickness_tolerance_nm"?: number;
        } | {
          "base_copper"?: never;
          "construction"?: ({
            "glass_construction"?: string;
            "kind": "core";
            "material"?: {
              "id": string;
              "revision": number;
            };
            "plies"?: never;
          } | {
            "glass_construction"?: never;
            "kind": "prepreg";
            "material"?: never;
            "plies": Array<{
              "glass_style"?: string;
              "id": string;
              "material"?: {
                "id": string;
                "revision": number;
              };
              "nominal_thickness_nm"?: number;
              "resin_content_ppm"?: number;
            }>;
          });
          "id": string;
          "kind": "dielectric";
          "layer"?: never;
          "material"?: string;
          "role"?: never;
          "thickness_basis"?: never;
          "thickness_nm"?: number;
          "thickness_tolerance_nm"?: number;
        })>;
      };
    };
    "silkscreen"?: {
      "pad_clearance_nm": number;
      "stroke_width_nm": number;
      "text_height_nm": number;
      "text_readability"?: ("off" | "bottom_or_right" | "bottom_or_left");
    };
  }): unknown;
  "pcb.cut"(options: {
    "board"?: string;
    "expected_revision": number;
    "items": {
      "arcs"?: Array<string>;
      "drawings"?: Array<string>;
      "footprints"?: Array<string>;
      "tracks"?: Array<string>;
      "vias"?: Array<string>;
      "zones"?: Array<string>;
    };
  }): unknown;
  "pcb.delete_drawing"(options: {
    "board"?: string;
    "drawing": string;
    "expected_revision": number;
  }): unknown;
  "pcb.delete_footprints"(options: {
    "board"?: string;
    "expected_revision": number;
    "footprints": Array<string>;
  }): unknown;
  "pcb.delete_items"(options: {
    "board"?: string;
    "expected_revision": number;
    "items": {
      "arcs"?: Array<string>;
      "drawings"?: Array<string>;
      "footprints"?: Array<string>;
      "tracks"?: Array<string>;
      "vias"?: Array<string>;
      "zones"?: Array<string>;
    };
  }): unknown;
  "pcb.delete_relations"(options: {
    "board"?: string;
    "expected_revision": number;
    "ids": Array<string>;
  }): unknown;
  "pcb.delete_tracks"(options: {
    "board"?: string;
    "expected_revision": number;
    "tracks"?: Array<string>;
    "vias"?: Array<string>;
  }): unknown;
  "pcb.delete_zones"(options: {
    "board"?: string;
    "expected_revision": number;
    "zones": Array<string>;
  }): unknown;
  "pcb.edit_outline_corners"(options: {
    "board"?: string;
    "corners"?: Array<number>;
    "drawing": string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "size_nm": number;
    "style": ("chamfer" | "round" | "fillet");
  }): unknown;
  "pcb.edit_relation"(options: {
    "board"?: string;
    "dry_run"?: boolean;
    "edit": {
      "driving"?: boolean;
      "label"?: ({
        "x_nm": number;
        "y_nm": number;
      } | null);
      "repick"?: {
        "kind": ("horizontal" | "vertical" | "aligned" | "point_edge" | "gap" | "align_h" | "align_v");
        "label"?: ({
          "x_nm": number;
          "y_nm": number;
        } | null);
        "refs": Array<({
          "corner"?: never;
          "def"?: never;
          "fp"?: never;
          "pad"?: never;
          "rect"?: never;
          "side"?: never;
          "tag": "board.origin";
        } | {
          "corner"?: never;
          "def": ({
            "id": string;
            "library": string;
            "revision": number;
          } | {
            "id": "generic-through-hole-2";
            "library"?: never;
            "revision": 1;
          });
          "fp": number;
          "pad"?: never;
          "rect"?: never;
          "side"?: never;
          "tag": "fp.origin";
        } | {
          "corner"?: never;
          "def": ({
            "id": string;
            "library": string;
            "revision": number;
          } | {
            "id": "generic-through-hole-2";
            "library"?: never;
            "revision": 1;
          });
          "fp": number;
          "pad": string;
          "rect"?: never;
          "side"?: never;
          "tag": "pad.center";
        } | {
          "corner": ("ll" | "lr" | "ur" | "ul");
          "def": ({
            "id": string;
            "library": string;
            "revision": number;
          } | {
            "id": "generic-through-hole-2";
            "library"?: never;
            "revision": 1;
          });
          "fp": number;
          "pad": string;
          "rect"?: never;
          "side"?: never;
          "tag": "pad.corner";
        } | {
          "corner"?: never;
          "def": ({
            "id": string;
            "library": string;
            "revision": number;
          } | {
            "id": "generic-through-hole-2";
            "library"?: never;
            "revision": 1;
          });
          "fp": number;
          "pad": string;
          "rect"?: never;
          "side": ("left" | "right" | "top" | "bottom");
          "tag": "pad.edge";
        } | {
          "corner"?: never;
          "def": ({
            "id": string;
            "library": string;
            "revision": number;
          } | {
            "id": "generic-through-hole-2";
            "library"?: never;
            "revision": 1;
          });
          "fp": number;
          "pad"?: never;
          "rect": number;
          "side": ("left" | "right" | "top" | "bottom");
          "tag": "courtyard.edge";
        })>;
        "suppressed"?: boolean;
      };
      "suppressed"?: boolean;
      "value_nm"?: number;
    };
    "expected_revision": number;
    "id": string;
  }): unknown;
  "pcb.edit_teardrops"(options: {
    "board": string;
    "dry_run"?: boolean;
    "edits": {
      "add": Array<{
        "id": string;
        "parameters": {
          "length": ({
            "nanometres"?: never;
            "percent": number;
          } | {
            "nanometres": number;
            "percent"?: never;
          });
          "max_length_nm"?: (number | null);
          "max_width_nm"?: (number | null);
          "width_pct": number;
        };
        "track": string;
        "via": string;
      }>;
      "remove": Array<string>;
    };
    "expected_revision": number;
  }): unknown;
  "pcb.escape_pads"(options: {
    "all_or_nothing"?: boolean;
    "board": string;
    "direction"?: ("auto" | "outward" | "left" | "right" | "up" | "down");
    "dry_run"?: boolean;
    "expected_revision": number;
    "max_reach_nm"?: number;
    "pads": Array<{
      "footprint": string;
      "pad": string;
    }>;
    "via_diameter_nm"?: number;
    "via_drill_nm"?: number;
    "width_nm"?: number;
  }): unknown;
  "pcb.estimate_impedance"(options: ({
    "board"?: string;
    "cover"?: ("none" | {
      "dk_millionths": number;
      "thickness_nm": number;
    });
    "error_bound_millionths"?: number;
    "section"?: {
      "copper_thickness_nm"?: number;
      "dk_millionths"?: number;
      "height_nm"?: number;
    };
    "side"?: ("front" | "back");
    "target"?: {
      "max_milliohm": number;
      "min_milliohm": number;
    };
    "track"?: string;
    "width_nm"?: number;
  } & ({
    "side"?: never;
    "track": string;
    "width_nm"?: never;
  } | {
    "side": ("front" | "back");
    "track"?: never;
    "width_nm": number;
  }))): unknown;
  "pcb.export_assembly"(options: {
    "assembly_profile"?: string;
    "board"?: string;
    "configuration"?: (null | ({
      "assembly_layers"?: boolean;
      "assembly_profile"?: {
        "profile": string;
        "revision": number;
      };
      "board": string;
      "drill": boolean;
      "file_stem": string;
      "gerber_layers": Array<string>;
      "name": string;
      "origin"?: ({
        "kind": "board_zero";
        "x_nm"?: never;
        "y_nm"?: never;
      } | {
        "kind": "outline_lower_left";
        "x_nm"?: never;
        "y_nm"?: never;
      } | {
        "kind": "point";
        "x_nm": number;
        "y_nm": number;
      });
      "placement_columns"?: Array<{
        "field": ("reference" | "value" | "footprint" | "x_mm" | "y_mm" | "rotation_deg" | "side" | "component_id");
        "title"?: string;
      }>;
      "test_netlist"?: boolean;
      "units": ("mm" | "in");
    } & ({
      "drill"?: true;
    } | {
      "gerber_layers"?: Array<string>;
    })));
    "dry_run"?: boolean;
    "format"?: "zip";
    "placement_columns"?: Array<{
      "field": ("reference" | "value" | "footprint" | "x_mm" | "y_mm" | "rotation_deg" | "side" | "component_id");
      "title"?: string;
    }>;
    "recipe"?: string;
    "variant"?: (null | string);
  }): unknown;
  "pcb.export_assembly_drawing"(options: {
    "board"?: string;
    "notes_layer"?: string;
    "origin"?: ("board_origin" | "placement_origin");
    "variant"?: (null | string);
  }): unknown;
  "pcb.export_dxf"(options: {
    "board"?: string;
    "holes"?: boolean;
    "layers"?: Array<string>;
    "origin"?: (null | {
      "kind": "board_zero";
      "x_nm"?: never;
      "y_nm"?: never;
    } | {
      "kind": "outline_lower_left";
      "x_nm"?: never;
      "y_nm"?: never;
    } | {
      "kind": "point";
      "x_nm": number;
      "y_nm": number;
    });
    "separate_files"?: boolean;
    "units"?: ("mm" | "inch");
  }): unknown;
  "pcb.export_easyeda_pro"(options: {
    "board"?: string;
  }): unknown;
  "pcb.export_fabrication"(options: {
    "board"?: string;
    "configuration"?: (null | ({
      "assembly_layers"?: boolean;
      "assembly_profile"?: {
        "profile": string;
        "revision": number;
      };
      "board": string;
      "drill": boolean;
      "file_stem": string;
      "gerber_layers": Array<string>;
      "name": string;
      "origin"?: ({
        "kind": "board_zero";
        "x_nm"?: never;
        "y_nm"?: never;
      } | {
        "kind": "outline_lower_left";
        "x_nm"?: never;
        "y_nm"?: never;
      } | {
        "kind": "point";
        "x_nm": number;
        "y_nm": number;
      });
      "panel"?: {
        "columns": number;
        "fiducials"?: Array<Array<number>>;
        "min_gap_nm"?: number;
        "rails_nm"?: Array<number>;
        "rotations"?: Array<(0 | 90 | 180 | 270)>;
        "rows": number;
        "spacing_nm": number;
        "tooling_holes"?: Array<Array<number>>;
      };
      "placement_columns"?: Array<{
        "field": ("reference" | "value" | "footprint" | "x_mm" | "y_mm" | "rotation_deg" | "side" | "component_id");
        "title"?: string;
      }>;
      "test_netlist"?: boolean;
      "units": ("mm" | "in");
    } & ({
      "drill"?: true;
    } | {
      "gerber_layers"?: Array<string>;
    })));
    "format"?: "zip";
    "neutral_net_names"?: boolean;
    "recipe"?: string;
    "skip_unfitted_paste"?: boolean;
    "variant"?: (null | string);
  }): unknown;
  "pcb.export_fabrication_drawing"(options: {
    "board"?: string;
  }): unknown;
  "pcb.export_idf"(options: {
    "board"?: string;
  }): unknown;
  "pcb.export_ipc2581"(options: {
    "board"?: string;
    "variant"?: (null | string);
  }): unknown;
  "pcb.export_netlist"(options: {
    "board"?: string;
    "dry_run"?: boolean;
  }): unknown;
  "pcb.export_specctra_dsn"(options: {
    "board"?: string;
  }): unknown;
  "pcb.export_stackup_ipc2581"(options: {
    "board"?: string;
    "expected_revision"?: number;
    "timestamp": string;
  }): unknown;
  "pcb.export_test_point_plot"(options: {
    "board": string;
    "purpose": ("assembly" | "fabrication");
  }): unknown;
  "pcb.export_test_points"(options: {
    "allow_under_part"?: boolean;
    "board": string;
    "density_cell_mm"?: number;
    "dry_run"?: boolean;
    "max_probes_per_cm2"?: number;
    "min_part_gap_mm"?: number;
    "min_probe_spacing_mm"?: number;
    "purpose": ("assembly" | "fabrication");
    "raw_csv"?: boolean;
  }): unknown;
  "pcb.fanout_pads"(options: {
    "all_or_nothing"?: boolean;
    "board": string;
    "direction"?: ("auto" | "outward" | "left" | "right" | "up" | "down");
    "dry_run"?: boolean;
    "expected_revision": number;
    "footprint"?: string;
    "max_reach_nm"?: number;
    "nets"?: Array<string>;
    "pads"?: Array<{
      "footprint": string;
      "pad": string;
    }>;
    "via_diameter_nm"?: number;
    "via_drill_nm"?: number;
    "width_nm"?: number;
  }): unknown;
  "pcb.feature_catalog"(options: {
    "board"?: string;
    "fp"?: string;
  }): unknown;
  "pcb.fence_route"(options: ({
    "board": string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "group": string;
    "negative_tracks"?: Array<string>;
    "offset_nm": number;
    "pair"?: string;
    "pitch_nm": number;
    "positive_tracks"?: Array<string>;
    "sides"?: ("both" | "left" | "right");
    "target": ({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    });
    "tracks"?: Array<string>;
    "via_diameter_nm"?: number;
    "via_drill_nm"?: number;
  } & ({
    "negative_tracks"?: never;
    "pair"?: never;
    "positive_tracks"?: never;
    "tracks": Array<string>;
  } | {
    "negative_tracks": Array<string>;
    "pair": string;
    "positive_tracks": Array<string>;
    "tracks"?: never;
  }))): unknown;
  "pcb.find_matching_objects"(options: {
    "board"?: string;
    "object": string;
    "properties"?: Array<("net" | "net_class" | "layer" | "width" | "diameter" | "drill" | "footprint" | "value" | "side")>;
    "within"?: {
      "arcs"?: Array<string>;
      "drawings"?: Array<string>;
      "footprints"?: Array<string>;
      "tracks"?: Array<string>;
      "vias"?: Array<string>;
      "zones"?: Array<string>;
    };
  }): unknown;
  "pcb.import_artwork"(options: {
    "anchor"?: ("file_origin" | "center" | "top_left" | "top_right" | "bottom_left" | "bottom_right");
    "board"?: string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "fill"?: ("outline" | "solid");
    "format": ("svg" | "dxf");
    "layer": string;
    "mirror"?: boolean;
    "origin"?: {
      "x_nm": number;
      "y_nm": number;
    };
    "replace_outline"?: boolean;
    "scale"?: number;
    "skip_unsupported"?: boolean;
    "source_layers"?: Array<string>;
    "stroke_nm"?: number;
    "text": string;
    "tolerance_nm"?: number;
    "units"?: ("mm" | "cm" | "m" | "in" | "mil" | "ft" | "um" | "pt" | "px");
  }): unknown;
  "pcb.initialize_board_setup"(options: {
    "board"?: string;
    "copper_layers": number;
    "expected_revision": number;
    "resolve_existing_footprints"?: boolean;
    "setup"?: {
      "layers": Array<{
        "id": string;
        "name": string;
        "purpose": ("copper" | "mask" | "paste" | "silkscreen" | "adhesive" | "fabrication" | "courtyard" | "outline" | "mechanical" | "user");
        "side"?: ("front" | "back");
      }>;
      "materials"?: Array<{
        "cte"?: Array<{
          "axis"?: ("x" | "y" | "z");
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "cte_ppb_per_k": number;
          "from_milli_c"?: number;
          "method"?: string;
          "region"?: ("below_tg" | "above_tg");
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "to_milli_c"?: number;
        }>;
        "cti"?: Array<({
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "cti_v"?: number;
          "material_group"?: ("I" | "II" | "IIIa" | "IIIb");
          "method"?: string;
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
        } & ({
          "cti_v": number;
        } | {
          "material_group": ("I" | "II" | "IIIa" | "IIIb");
        }))>;
        "dielectric"?: Array<({
          "axis"?: ("x" | "y" | "z");
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "df_millionths"?: number;
          "dk_millionths"?: number;
          "frequency_hz"?: number;
          "glass_construction"?: string;
          "method"?: string;
          "resin_content_ppm"?: number;
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "specimen_thickness_nm"?: number;
          "temperature_milli_c"?: number;
          "value_kind"?: ("test" | "design");
        } & ({
          "dk_millionths": number;
        } | {
          "df_millionths": number;
        }))>;
        "dielectric_strength"?: Array<{
          "axis"?: ("x" | "y" | "z");
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "breakdown_v": number;
          "method"?: string;
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "specimen_thickness_nm": number;
        }>;
        "family"?: string;
        "id": string;
        "manufacturer"?: string;
        "name": string;
        "product"?: string;
        "revision": number;
        "source"?: {
          "document": string;
          "locator"?: string;
          "revision"?: string;
        };
        "tg"?: Array<{
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "method": ("dsc" | "tma" | "dma");
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "temperature_milli_c": number;
          "test_standard"?: string;
        }>;
        "thermal_conductivity"?: Array<{
          "axis"?: ("x" | "y" | "z");
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "conductivity_mw_per_m_k": number;
          "method"?: string;
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "temperature_milli_c"?: number;
        }>;
      }>;
      "stackup": {
        "back_solder_mask"?: {
          "df_millionths"?: number;
          "dk_millionths": number;
          "material"?: string;
          "source"?: {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "thickness_nm": number;
        };
        "declared_minimum_thickness_nm"?: number;
        "finished_thickness_nm"?: number;
        "finished_thickness_tolerance_nm"?: number;
        "front_solder_mask"?: {
          "df_millionths"?: number;
          "dk_millionths": number;
          "material"?: string;
          "source"?: {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "thickness_nm": number;
        };
        "id": string;
        "layer_groups"?: Array<{
          "id": string;
          "layers": Array<string>;
          "name": string;
        }>;
        "strata": Array<({
          "base_copper"?: {
            "thickness_nm"?: number;
            "weight_milli_oz"?: number;
          };
          "construction"?: never;
          "id"?: never;
          "kind": "copper";
          "layer": string;
          "material"?: never;
          "role"?: ("signal" | "plane" | "mixed");
          "thickness_basis"?: ("nominal" | "minimum");
          "thickness_nm"?: number;
          "thickness_tolerance_nm"?: number;
        } | {
          "base_copper"?: never;
          "construction"?: ({
            "glass_construction"?: string;
            "kind": "core";
            "material"?: {
              "id": string;
              "revision": number;
            };
            "plies"?: never;
          } | {
            "glass_construction"?: never;
            "kind": "prepreg";
            "material"?: never;
            "plies": Array<{
              "glass_style"?: string;
              "id": string;
              "material"?: {
                "id": string;
                "revision": number;
              };
              "nominal_thickness_nm"?: number;
              "resin_content_ppm"?: number;
            }>;
          });
          "id": string;
          "kind": "dielectric";
          "layer"?: never;
          "material"?: string;
          "role"?: never;
          "thickness_basis"?: never;
          "thickness_nm"?: number;
          "thickness_tolerance_nm"?: number;
        })>;
      };
    };
    "silkscreen"?: {
      "pad_clearance_nm": number;
      "stroke_width_nm": number;
      "text_height_nm": number;
      "text_readability"?: ("off" | "bottom_or_right" | "bottom_or_left");
    };
  }): unknown;
  "pcb.initialize_update_baseline"(options: {
    "board"?: string;
    "expected_revision": number;
  }): unknown;
  "pcb.inspect_layer_groups"(options: {
    "board"?: string;
  }): unknown;
  "pcb.inspect_model_states"(options: {
    "board"?: string;
  }): unknown;
  "pcb.inspect_pad_openings"(options: {
    "board"?: string;
    "side": ("front" | "back");
    "target": {
      "footprint": string;
      "pad": string;
    };
  }): unknown;
  "pcb.inspect_region"(options: {
    "board"?: string;
    "bounds": {
      "max": {
        "x_nm": number;
        "y_nm": number;
      };
      "min": {
        "x_nm": number;
        "y_nm": number;
      };
    };
    "expected_revision"?: number;
    "kinds"?: Array<("footprints" | "pads" | "tracks" | "arcs" | "vias" | "zones")>;
    "layer"?: string;
    "limit"?: number;
    "max_bytes"?: number;
    "offset"?: number;
  }): unknown;
  "pcb.inspect_via_contacts"(options: {
    "board"?: string;
    "expected_revision"?: number;
    "vias": Array<string>;
  }): unknown;
  "pcb.inspect_zone_fill"(options: {
    "board"?: string;
    "geometry"?: boolean;
    "max_points"?: number;
    "region"?: {
      "max_x_nm": number;
      "max_y_nm": number;
      "min_x_nm": number;
      "min_y_nm": number;
    };
    "zones"?: Array<string>;
  }): unknown;
  "pcb.match_block_targets"(options: {
    "board"?: string;
    "footprints": Array<string>;
  }): unknown;
  "pcb.matching_group_report"(options: {
    "board"?: string;
    "group"?: string;
  }): unknown;
  "pcb.measure_routes"(options: {
    "board"?: string;
    "from"?: {
      "footprint": string;
      "pad": string;
    };
    "pair"?: string;
    "target"?: ({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    });
    "to"?: {
      "footprint": string;
      "pad": string;
    };
  }): unknown;
  "pcb.measure_signal_path"(options: {
    "board"?: string;
    "from": {
      "footprint": string;
      "pad": string;
    };
    "through"?: Array<string>;
    "to": {
      "footprint": string;
      "pad": string;
    };
  }): unknown;
  "pcb.merge_tracks"(options: {
    "board": string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "tracks": Array<string>;
  }): unknown;
  "pcb.merge_zones"(options: {
    "board"?: string;
    "expected_revision": number;
    "keep"?: string;
    "zones": Array<string>;
  }): unknown;
  "pcb.move_items"(options: {
    "board"?: string;
    "dx_nm": number;
    "dy_nm": number;
    "expected_revision": number;
    "items": {
      "arcs"?: Array<string>;
      "drawings"?: Array<string>;
      "footprints"?: Array<string>;
      "tracks"?: Array<string>;
      "vias"?: Array<string>;
      "zones"?: Array<string>;
    };
    "preserve_contacts"?: boolean;
  }): unknown;
  "pcb.move_tracks"(options: {
    "board"?: string;
    "dx_nm": number;
    "dy_nm": number;
    "expected_revision": number;
    "tracks"?: Array<string>;
    "vias"?: Array<string>;
  }): unknown;
  "pcb.paste"(options: {
    "board"?: string;
    "expected_revision": number;
    "layers"?: Record<string, string>;
    "net_name_suffix"?: string;
    "references"?: ("renumber" | "preserve");
    "reuse_components"?: boolean;
    "rotation"?: (0 | 90 | 180 | 270);
    "schematic_targets"?: Record<string, {
      "at": {
        "x_nm": number;
        "y_nm": number;
      };
      "sheet": string;
    }>;
    "text": string;
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "pcb.place_assigned_footprint"(options: {
    "board"?: string;
    "component": string;
    "expected_revision": number;
    "rotation"?: number;
    "side"?: ("front" | "back");
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "pcb.place_assigned_footprints"(options: {
    "board"?: string;
    "components": Array<string>;
    "expected_revision": number;
    "rotation"?: (0 | 90 | 180 | 270);
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "pcb.place_footprint"(options: {
    "board"?: string;
    "definition": ("generic-through-hole-2" | "resistor-0402" | "resistor-0603" | "capacitor-0402" | "capacitor-0603" | "led-0402" | "sot23" | "header-1x02-254" | "resistor-0805" | "resistor-1206" | "soic8" | "sot563" | "sot323" | "sod123" | "header-1x03-254" | "header-1x04-254" | "header-1x06-254" | "header-1x08-254" | "header-2x03-254" | "capacitor-0805" | "capacitor-1206");
    "expected_revision": number;
    "mapping"?: Record<string, (string | Array<string>)>;
    "pin_1_pad"?: (1 | 2);
    "sheet"?: string;
    "symbol": string;
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "pcb.place_footprint_array"(options: ({
    "anchor"?: ("top_left" | "top_right" | "bottom_left" | "bottom_right");
    "board"?: string;
    "center"?: {
      "x_nm": number;
      "y_nm": number;
    };
    "clockwise"?: boolean;
    "column_pitch_nm"?: number;
    "columns"?: number;
    "coordinate_frame"?: ("board_zero" | "placement_origin");
    "count"?: number;
    "dry_run"?: boolean;
    "expected_revision": number;
    "footprints": Array<string>;
    "kind": ("grid" | "circular");
    "rotate_copies"?: boolean;
    "row_pitch_nm"?: number;
    "rows"?: number;
    "step_mdeg"?: number;
  } & ({
    "center"?: never;
    "clockwise"?: never;
    "columns": number;
    "count"?: never;
    "kind"?: "grid";
    "rotate_copies"?: never;
    "rows": number;
    "step_mdeg"?: never;
  } | {
    "anchor"?: never;
    "center": {
      "x_nm": number;
      "y_nm": number;
    };
    "column_pitch_nm"?: never;
    "columns"?: never;
    "count": number;
    "kind"?: "circular";
    "row_pitch_nm"?: never;
    "rows"?: never;
  }))): unknown;
  "pcb.place_near_pad"(options: {
    "anchor_footprint": string;
    "anchor_pad": string;
    "board"?: string;
    "direction"?: ("auto" | "left" | "right" | "above" | "below");
    "expected_revision": number;
    "footprint": string;
    "gap_nm"?: number;
    "rotation"?: number;
    "side"?: ("front" | "back");
  }): unknown;
  "pcb.placement_forces"(options: {
    "board"?: string;
    "footprints"?: Array<string>;
    "limit"?: number;
  }): unknown;
  "pcb.placement_report"(options: {
    "board"?: string;
    "footprints"?: Array<string>;
    "limit"?: number;
  }): unknown;
  "pcb.plan_route"(options: {
    "board"?: string;
    "budget"?: number;
    "expected_revision"?: number;
    "fixed"?: Array<({
      "at"?: never;
      "diameter_nm"?: never;
      "end": {
        "x_nm": number;
        "y_nm": number;
      };
      "kind": "segment";
      "layer": string;
      "start": {
        "x_nm": number;
        "y_nm": number;
      };
      "width_nm": number;
    } | {
      "at": {
        "x_nm": number;
        "y_nm": number;
      };
      "diameter_nm": number;
      "end"?: never;
      "kind": "via";
      "layer"?: never;
      "start"?: never;
      "width_nm"?: never;
    })>;
    "flipped"?: boolean;
    "from": {
      "x_nm": number;
      "y_nm": number;
    };
    "layer": string;
    "merge_same_net"?: boolean;
    "mode"?: ("walkaround" | "shove" | "shove_vias" | "highlight");
    "posture"?: ("diagonal" | "orthogonal");
    "previous"?: Array<{
      "x_nm": number;
      "y_nm": number;
    }>;
    "replacements"?: Array<{
      "points": Array<{
        "x_nm": number;
        "y_nm": number;
      }>;
      "track": string;
    }>;
    "to": {
      "x_nm": number;
      "y_nm": number;
    };
    "trace"?: Array<{
      "x_nm": number;
      "y_nm": number;
    }>;
    "via_moves"?: Array<{
      "at": {
        "x_nm": number;
        "y_nm": number;
      };
      "via": string;
    }>;
    "width_nm"?: number;
  }): unknown;
  "pcb.prepare_coordinate_paste"(options: {
    "closed": boolean;
    "expected_revision": number;
    "invert_y"?: boolean;
    "text": string;
    "units": ("mm" | "mil");
  }): unknown;
  "pcb.preroute_check"(options: {
    "board"?: string;
    "expected_revision"?: number;
    "grid_nm"?: number;
  }): unknown;
  "pcb.preview_assembly_profile"(options: {
    "board": string;
    "expected_revision": number;
    "profile": string;
    "revision": (number | null);
  }): unknown;
  "pcb.preview_board_setup"(options: {
    "board"?: string;
    "expected_revision": number;
    "reference_intent"?: {
      "plane_defaults"?: Array<{
        "layer": string;
        "net": string;
      }>;
      "profiles"?: Array<{
        "id": string;
        "name": string;
        "signals": Array<({
          "above"?: {
            "layer": string;
            "net": string;
          };
          "below"?: {
            "layer": string;
            "net": string;
          };
          "signal_layer": string;
        } & ({
          "above": {
            "layer": string;
            "net": string;
          };
        } | {
          "below": {
            "layer": string;
            "net": string;
          };
        }))>;
      }>;
    };
    "resolve_existing_footprints"?: boolean;
    "review_reference_bindings"?: Array<({
      "kind": "plane_default";
      "layer": string;
      "profile"?: never;
      "side"?: never;
      "signal_layer"?: never;
    } | {
      "kind": "profile_side";
      "layer"?: never;
      "profile": string;
      "side": ("above" | "below");
      "signal_layer": string;
    })>;
    "setup": {
      "layers": Array<{
        "id": string;
        "name": string;
        "purpose": ("copper" | "mask" | "paste" | "silkscreen" | "adhesive" | "fabrication" | "courtyard" | "outline" | "mechanical" | "user");
        "side"?: ("front" | "back");
      }>;
      "materials"?: Array<{
        "cte"?: Array<{
          "axis"?: ("x" | "y" | "z");
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "cte_ppb_per_k": number;
          "from_milli_c"?: number;
          "method"?: string;
          "region"?: ("below_tg" | "above_tg");
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "to_milli_c"?: number;
        }>;
        "cti"?: Array<({
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "cti_v"?: number;
          "material_group"?: ("I" | "II" | "IIIa" | "IIIb");
          "method"?: string;
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
        } & ({
          "cti_v": number;
        } | {
          "material_group": ("I" | "II" | "IIIa" | "IIIb");
        }))>;
        "dielectric"?: Array<({
          "axis"?: ("x" | "y" | "z");
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "df_millionths"?: number;
          "dk_millionths"?: number;
          "frequency_hz"?: number;
          "glass_construction"?: string;
          "method"?: string;
          "resin_content_ppm"?: number;
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "specimen_thickness_nm"?: number;
          "temperature_milli_c"?: number;
          "value_kind"?: ("test" | "design");
        } & ({
          "dk_millionths": number;
        } | {
          "df_millionths": number;
        }))>;
        "dielectric_strength"?: Array<{
          "axis"?: ("x" | "y" | "z");
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "breakdown_v": number;
          "method"?: string;
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "specimen_thickness_nm": number;
        }>;
        "family"?: string;
        "id": string;
        "manufacturer"?: string;
        "name": string;
        "product"?: string;
        "revision": number;
        "source"?: {
          "document": string;
          "locator"?: string;
          "revision"?: string;
        };
        "tg"?: Array<{
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "method": ("dsc" | "tma" | "dma");
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "temperature_milli_c": number;
          "test_standard"?: string;
        }>;
        "thermal_conductivity"?: Array<{
          "axis"?: ("x" | "y" | "z");
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "conductivity_mw_per_m_k": number;
          "method"?: string;
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "temperature_milli_c"?: number;
        }>;
      }>;
      "stackup": {
        "back_solder_mask"?: {
          "df_millionths"?: number;
          "dk_millionths": number;
          "material"?: string;
          "source"?: {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "thickness_nm": number;
        };
        "declared_minimum_thickness_nm"?: number;
        "finished_thickness_nm"?: number;
        "finished_thickness_tolerance_nm"?: number;
        "front_solder_mask"?: {
          "df_millionths"?: number;
          "dk_millionths": number;
          "material"?: string;
          "source"?: {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "thickness_nm": number;
        };
        "id": string;
        "layer_groups"?: Array<{
          "id": string;
          "layers": Array<string>;
          "name": string;
        }>;
        "strata": Array<({
          "base_copper"?: {
            "thickness_nm"?: number;
            "weight_milli_oz"?: number;
          };
          "construction"?: never;
          "id"?: never;
          "kind": "copper";
          "layer": string;
          "material"?: never;
          "role"?: ("signal" | "plane" | "mixed");
          "thickness_basis"?: ("nominal" | "minimum");
          "thickness_nm"?: number;
          "thickness_tolerance_nm"?: number;
        } | {
          "base_copper"?: never;
          "construction"?: ({
            "glass_construction"?: string;
            "kind": "core";
            "material"?: {
              "id": string;
              "revision": number;
            };
            "plies"?: never;
          } | {
            "glass_construction"?: never;
            "kind": "prepreg";
            "material"?: never;
            "plies": Array<{
              "glass_style"?: string;
              "id": string;
              "material"?: {
                "id": string;
                "revision": number;
              };
              "nominal_thickness_nm"?: number;
              "resin_content_ppm"?: number;
            }>;
          });
          "id": string;
          "kind": "dielectric";
          "layer"?: never;
          "material"?: string;
          "role"?: never;
          "thickness_basis"?: never;
          "thickness_nm"?: number;
          "thickness_tolerance_nm"?: number;
        })>;
      };
    };
    "silkscreen"?: {
      "pad_clearance_nm": number;
      "stroke_width_nm": number;
      "text_height_nm": number;
      "text_readability"?: ("off" | "bottom_or_right" | "bottom_or_left");
    };
  }): unknown;
  "pcb.preview_plane_zone"(options: {
    "board": string;
    "expected_revision": number;
    "layer": string;
    "net"?: string;
    "options"?: {
      "clearance_nm"?: number;
      "connection": ("thermal" | "solid" | "none");
      "hatch"?: {
        "angle_mdeg"?: number;
        "gap_nm": number;
        "line_width_nm": number;
      };
      "min_island_area_nm2": number;
      "min_unconnected_island_area_nm2"?: number;
      "min_width_nm"?: (0 | number);
      "priority": number;
      "remove_unconnected_islands"?: boolean;
      "spoke_width_nm": number;
      "thermal_gap_nm": number;
    };
    "pullback_nm"?: number;
    "tie_to_outline"?: boolean;
  }): unknown;
  "pcb.preview_reference_rename"(options: {
    "board": string;
    "expected_revision": number;
    "footprint": string;
    "reference": string;
  }): unknown;
  "pcb.preview_reference_renumber"(options: {
    "board": string;
    "expected_revision": number;
  }): unknown;
  "pcb.preview_relation"(options: {
    "expected_revision": number;
    "intent": ({
      "command": "pcb.cut";
      "params": {
        "board"?: string;
        "items": {
          "arcs"?: Array<string>;
          "drawings"?: Array<string>;
          "footprints"?: Array<string>;
          "tracks"?: Array<string>;
          "vias"?: Array<string>;
          "zones"?: Array<string>;
        };
      };
    } | {
      "command": "pcb.delete_items";
      "params": {
        "board"?: string;
        "items": {
          "arcs"?: Array<string>;
          "drawings"?: Array<string>;
          "footprints"?: Array<string>;
          "tracks"?: Array<string>;
          "vias"?: Array<string>;
          "zones"?: Array<string>;
        };
      };
    } | {
      "command": "pcb.delete_footprints";
      "params": {
        "board"?: string;
        "footprints": Array<string>;
      };
    } | {
      "command": "schematic.cut";
      "params": {
        "items": {
          "bus_entries"?: Array<string>;
          "buses"?: Array<string>;
          "graphics"?: Array<string>;
          "hierarchical_labels"?: Array<string>;
          "net_labels"?: Array<string>;
          "no_connects"?: Array<({
            "junction"?: never;
            "part": string;
            "terminal": string;
          } | {
            "junction": string;
            "part"?: never;
            "terminal"?: never;
          })>;
          "sheet_pins"?: Array<string>;
          "sheets"?: Array<string>;
          "symbols": Array<string>;
          "texts"?: Array<string>;
          "wires": Array<string>;
        };
        "objects"?: Array<string>;
        "sheet"?: string;
      };
    } | {
      "command": "schematic.delete_items";
      "params": {
        "items": {
          "bus_entries"?: Array<string>;
          "buses"?: Array<string>;
          "graphics"?: Array<string>;
          "hierarchical_labels"?: Array<string>;
          "net_labels"?: Array<string>;
          "no_connects"?: Array<({
            "junction"?: never;
            "part": string;
            "terminal": string;
          } | {
            "junction": string;
            "part"?: never;
            "terminal"?: never;
          })>;
          "sheet_pins"?: Array<string>;
          "sheets"?: Array<string>;
          "symbols": Array<string>;
          "texts"?: Array<string>;
          "wires": Array<string>;
        };
        "keep_wires"?: boolean;
        "sheet"?: string;
      };
    } | {
      "command": "schematic.delete_symbol";
      "params": {
        "keep_wires"?: boolean;
        "sheet"?: string;
        "symbol": string;
      };
    } | {
      "command": "sheet.delete";
      "params": {
        "sheet": string;
      };
    } | {
      "command": "pcb.move_items";
      "params": {
        "board"?: string;
        "dx_nm": number;
        "dy_nm": number;
        "items": {
          "arcs"?: Array<string>;
          "drawings"?: Array<string>;
          "footprints"?: Array<string>;
          "tracks"?: Array<string>;
          "vias"?: Array<string>;
          "zones"?: Array<string>;
        };
        "preserve_contacts"?: boolean;
      };
    } | {
      "command": "pcb.set_footprint_transform";
      "params": {
        "board"?: string;
        "drag_tracks"?: boolean;
        "footprint": string;
        "rotation": number;
        "side"?: ("front" | "back");
        "x_nm": number;
        "y_nm": number;
      };
    } | {
      "command": "pcb.align_footprints";
      "params": {
        "board"?: string;
        "footprints": Array<string>;
        "mode": ("left" | "right" | "top" | "bottom" | "center_x" | "center_y" | "distribute_x" | "distribute_y");
        "pitch_nm"?: number;
        "reference_footprint"?: string;
      };
    } | {
      "command": "pcb.add_drawing";
      "params": {
        "arcs"?: Array<{
          "center": {
            "x_nm": number;
            "y_nm": number;
          };
          "direction": ("clockwise" | "counterclockwise");
          "edge": number;
        }>;
        "board"?: string;
        "closed": boolean;
        "code"?: {
          "content": string;
          "error_correction"?: ("low" | "medium" | "quartile" | "high");
          "inverted"?: boolean;
          "mirrored"?: boolean;
          "module_nm": number;
          "rotation_deg"?: (0 | 90 | 180 | 270);
          "symbology": "qr";
        };
        "filled"?: boolean;
        "layer": string;
        "points": Array<{
          "x_nm": number;
          "y_nm": number;
        }>;
        "stroke_nm"?: number;
        "text"?: {
          "content": string;
          "height_nm": number;
          "horizontal": ("start" | "middle" | "end");
          "mirrored": boolean;
          "rotation_mdeg": number;
          "vertical": ("top" | "middle" | "bottom");
          "width_nm": number;
        };
      };
    } | {
      "command": "pcb.set_drawing";
      "params": {
        "arcs"?: Array<{
          "center": {
            "x_nm": number;
            "y_nm": number;
          };
          "direction": ("clockwise" | "counterclockwise");
          "edge": number;
        }>;
        "board"?: string;
        "closed": boolean;
        "code"?: {
          "content": string;
          "error_correction"?: ("low" | "medium" | "quartile" | "high");
          "inverted"?: boolean;
          "mirrored"?: boolean;
          "module_nm": number;
          "rotation_deg"?: (0 | 90 | 180 | 270);
          "symbology": "qr";
        };
        "drawing": string;
        "filled"?: boolean;
        "points": Array<{
          "x_nm": number;
          "y_nm": number;
        }>;
        "stroke_nm"?: number;
        "text"?: {
          "content": string;
          "height_nm": number;
          "horizontal": ("start" | "middle" | "end");
          "mirrored": boolean;
          "rotation_mdeg": number;
          "vertical": ("top" | "middle" | "bottom");
          "width_nm": number;
        };
      };
    } | {
      "command": "pcb.delete_drawing";
      "params": {
        "board"?: string;
        "drawing": string;
      };
    } | {
      "command": "pcb.set_placement_origin";
      "params": {
        "board": string;
        "origin": (null | {
          "kind": "board_zero";
          "x_nm"?: never;
          "y_nm"?: never;
        } | {
          "kind": "outline_lower_left";
          "x_nm"?: never;
          "y_nm"?: never;
        } | {
          "kind": "point";
          "x_nm": number;
          "y_nm": number;
        });
      };
    } | {
      "command": "pcb.assign_footprint";
      "params": {
        "board"?: string;
        "component": string;
        "definition": string;
        "definition_revision": number;
        "library": string;
        "mapping": Record<string, (string | Array<string>)>;
        "unconnected_pads"?: Array<string>;
      };
    } | {
      "command": "part.set_selection";
      "params": {
        "component": string;
        "manufacturer"?: (null | {
          "id": string;
          "library": string;
          "revision": number;
        });
        "manufacturer_digest"?: string;
        "package"?: (string | null);
        "requirements"?: Record<string, ({
          "maximum"?: never;
          "minimum"?: never;
          "operator": ("exact" | "at_least" | "at_most");
          "value": {
            "type": ("quantity" | "integer" | "choice" | "text" | "boolean");
            "unit"?: string;
            "value": unknown;
          };
          "values"?: never;
        } | {
          "maximum": {
            "type": ("quantity" | "integer" | "choice" | "text" | "boolean");
            "unit"?: string;
            "value": unknown;
          };
          "minimum": {
            "type": ("quantity" | "integer" | "choice" | "text" | "boolean");
            "unit"?: string;
            "value": unknown;
          };
          "operator": "range";
          "value"?: never;
          "values"?: never;
        } | {
          "maximum"?: never;
          "minimum"?: never;
          "operator": "one_of";
          "value"?: never;
          "values": Array<{
            "type": ("quantity" | "integer" | "choice" | "text" | "boolean");
            "unit"?: string;
            "value": unknown;
          }>;
        })>;
      };
    } | {
      "command": "pcb.set_pad_properties";
      "params": {
        "board"?: string;
        "footprint": string;
        "pad": string;
        "properties": (object | null);
      };
    } | {
      "command": "pcb.swap_footprints";
      "params": {
        "board"?: string;
        "footprints": Array<string>;
      };
    } | {
      "command": "pcb.arrange_on_circle";
      "params": {
        "board"?: string;
        "center": {
          "x_nm": number;
          "y_nm": number;
        };
        "clockwise"?: boolean;
        "facing"?: ("keep" | "center" | "outward");
        "footprints": Array<string>;
        "order"?: ("given" | "reference" | "current");
        "radius_nm": number;
        "rotation"?: number;
        "start_mdeg"?: number;
        "step_mdeg"?: number;
      };
    });
    "remap_choices"?: Array<{
      "choice": ({
        "kind": "correspond";
        "reference"?: never;
      } | {
        "kind": "keep_lost";
        "reference"?: never;
      } | {
        "kind": "repick";
        "reference": ({
          "corner"?: never;
          "def"?: never;
          "fp"?: never;
          "pad"?: never;
          "rect"?: never;
          "side"?: never;
          "tag": "board.origin";
        } | {
          "corner"?: never;
          "def": ({
            "id": string;
            "library": string;
            "revision": number;
          } | {
            "id": "generic-through-hole-2";
            "library"?: never;
            "revision": 1;
          });
          "fp": number;
          "pad"?: never;
          "rect"?: never;
          "side"?: never;
          "tag": "fp.origin";
        } | {
          "corner"?: never;
          "def": ({
            "id": string;
            "library": string;
            "revision": number;
          } | {
            "id": "generic-through-hole-2";
            "library"?: never;
            "revision": 1;
          });
          "fp": number;
          "pad": string;
          "rect"?: never;
          "side"?: never;
          "tag": "pad.center";
        } | {
          "corner": ("ll" | "lr" | "ur" | "ul");
          "def": ({
            "id": string;
            "library": string;
            "revision": number;
          } | {
            "id": "generic-through-hole-2";
            "library"?: never;
            "revision": 1;
          });
          "fp": number;
          "pad": string;
          "rect"?: never;
          "side"?: never;
          "tag": "pad.corner";
        } | {
          "corner"?: never;
          "def": ({
            "id": string;
            "library": string;
            "revision": number;
          } | {
            "id": "generic-through-hole-2";
            "library"?: never;
            "revision": 1;
          });
          "fp": number;
          "pad": string;
          "rect"?: never;
          "side": ("left" | "right" | "top" | "bottom");
          "tag": "pad.edge";
        } | {
          "corner"?: never;
          "def": ({
            "id": string;
            "library": string;
            "revision": number;
          } | {
            "id": "generic-through-hole-2";
            "library"?: never;
            "revision": 1;
          });
          "fp": number;
          "pad"?: never;
          "rect": number;
          "side": ("left" | "right" | "top" | "bottom");
          "tag": "courtyard.edge";
        });
      });
      "pick": (0 | 1);
      "relation": string;
    }>;
  }): unknown;
  "pcb.preview_stackup_ipc2581"(options: {
    "board"?: string;
    "expected_revision": number;
    "resolve_existing_footprints"?: boolean;
    "stackup"?: string;
    "xml": string;
  }): unknown;
  "pcb.preview_update"(options: {
    "board"?: string;
    "exclude_changes"?: Array<number>;
    "expected_revision": number;
    "relink_by_designator"?: boolean;
    "remap_choices"?: Array<{
      "choice": ({
        "kind": "correspond";
        "reference"?: never;
      } | {
        "kind": "keep_lost";
        "reference"?: never;
      } | {
        "kind": "repick";
        "reference": ({
          "corner"?: never;
          "def"?: never;
          "fp"?: never;
          "pad"?: never;
          "rect"?: never;
          "side"?: never;
          "tag": "board.origin";
        } | {
          "corner"?: never;
          "def": ({
            "id": string;
            "library": string;
            "revision": number;
          } | {
            "id": "generic-through-hole-2";
            "library"?: never;
            "revision": 1;
          });
          "fp": number;
          "pad"?: never;
          "rect"?: never;
          "side"?: never;
          "tag": "fp.origin";
        } | {
          "corner"?: never;
          "def": ({
            "id": string;
            "library": string;
            "revision": number;
          } | {
            "id": "generic-through-hole-2";
            "library"?: never;
            "revision": 1;
          });
          "fp": number;
          "pad": string;
          "rect"?: never;
          "side"?: never;
          "tag": "pad.center";
        } | {
          "corner": ("ll" | "lr" | "ur" | "ul");
          "def": ({
            "id": string;
            "library": string;
            "revision": number;
          } | {
            "id": "generic-through-hole-2";
            "library"?: never;
            "revision": 1;
          });
          "fp": number;
          "pad": string;
          "rect"?: never;
          "side"?: never;
          "tag": "pad.corner";
        } | {
          "corner"?: never;
          "def": ({
            "id": string;
            "library": string;
            "revision": number;
          } | {
            "id": "generic-through-hole-2";
            "library"?: never;
            "revision": 1;
          });
          "fp": number;
          "pad": string;
          "rect"?: never;
          "side": ("left" | "right" | "top" | "bottom");
          "tag": "pad.edge";
        } | {
          "corner"?: never;
          "def": ({
            "id": string;
            "library": string;
            "revision": number;
          } | {
            "id": "generic-through-hole-2";
            "library"?: never;
            "revision": 1;
          });
          "fp": number;
          "pad"?: never;
          "rect": number;
          "side": ("left" | "right" | "top" | "bottom");
          "tag": "courtyard.edge";
        });
      });
      "pick": (0 | 1);
      "relation": string;
    }>;
  }): unknown;
  "pcb.propose_parallel_run_fix"(options: ({
    "board"?: string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "layer"?: string;
    "move_net"?: ({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    });
    "nets"?: Array<({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    })>;
    "tracks"?: Array<string>;
  } & ({
    "nets": Array<({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    })>;
    "tracks"?: never;
  } | {
    "nets"?: never;
    "tracks": Array<string>;
  }))): unknown;
  "pcb.propose_swaps"(options: {
    "board"?: string;
    "footprints"?: Array<string>;
    "include_routed"?: boolean;
    "limit"?: number;
  }): unknown;
  "pcb.refill_zones"(options: {
    "board"?: string;
  }): unknown;
  "pcb.relations"(options: {
    "board"?: string;
  }): unknown;
  "pcb.remove_stitch_group"(options: {
    "board": string;
    "expected_revision": number;
    "group": string;
  }): unknown;
  "pcb.remove_waiver"(options: {
    "board": string;
    "expected_revision": number;
    "waiver": string;
  }): unknown;
  "pcb.replace_track_path"(options: {
    "board"?: string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "layer"?: string;
    "points": Array<{
      "x_nm": number;
      "y_nm": number;
    }>;
    "tracks": Array<string>;
    "width_nm"?: number;
  }): unknown;
  "pcb.reshape_tracks"(options: {
    "allow_clearance_violations"?: boolean;
    "allow_copper_collisions"?: boolean;
    "board"?: string;
    "expected_revision": number;
    "mode"?: ("shove" | "shove_vias" | "walkaround" | "highlight");
    "remove_loops"?: boolean;
    "remove_vias"?: boolean;
    "tracks": Array<{
      "bends"?: Array<{
        "x_nm": number;
        "y_nm": number;
      }>;
      "end": {
        "x_nm": number;
        "y_nm": number;
      };
      "start": {
        "x_nm": number;
        "y_nm": number;
      };
      "track": string;
    }>;
  }): unknown;
  "pcb.resolve_bus_connections"(options: {
    "board"?: string;
    "bus": ({
      "label"?: never;
      "name": string;
      "sheet"?: string;
    } | {
      "label": string;
      "name"?: never;
      "sheet": string;
    });
    "expected_revision"?: number;
  }): unknown;
  "pcb.resolve_connectivity"(options: {
    "board"?: string;
    "expected_revision"?: number;
    "target": ({
      "footprint"?: never;
      "id"?: never;
      "index": number;
      "kind": "net";
      "pad"?: never;
    } | {
      "footprint": string;
      "id"?: never;
      "index"?: never;
      "kind": "pad";
      "pad": string;
    } | {
      "footprint"?: never;
      "id": string;
      "index"?: never;
      "kind": "copper";
      "pad"?: never;
    });
  }): unknown;
  "pcb.round_track_corners"(options: ({
    "board"?: string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "radius_nm"?: number;
    "radius_widths"?: number;
    "tracks": Array<string>;
  } & ({
    "radius_nm": number;
    "radius_widths"?: never;
  } | {
    "radius_nm"?: never;
    "radius_widths": number;
  }))): unknown;
  "pcb.route_bundle"(options: {
    "board"?: string;
    "centerline": Array<{
      "x_nm": number;
      "y_nm": number;
    }>;
    "corner_radius_nm"?: number;
    "dry_run"?: boolean;
    "ends"?: Array<({
      "at"?: never;
      "footprint": string;
      "pad": string;
      "track"?: never;
      "via"?: never;
    } | {
      "at"?: never;
      "footprint"?: never;
      "pad"?: never;
      "track"?: never;
      "via": string;
    } | {
      "at": ("start" | "end");
      "footprint"?: never;
      "pad"?: never;
      "track": string;
      "via"?: never;
    })>;
    "expected_revision": number;
    "gap_nm": number;
    "keep_start_spacing"?: boolean;
    "layer": string;
    "pair_gap_nm"?: number;
    "sideways_steps"?: Array<{
      "at": number;
      "early"?: boolean;
    }>;
    "starts": Array<({
      "at"?: never;
      "footprint": string;
      "pad": string;
      "track"?: never;
      "via"?: never;
    } | {
      "at"?: never;
      "footprint"?: never;
      "pad"?: never;
      "track"?: never;
      "via": string;
    } | {
      "at": ("start" | "end");
      "footprint"?: never;
      "pad"?: never;
      "track": string;
      "via"?: never;
    })>;
    "wide_gap_nm"?: number;
    "wide_starts"?: Array<number>;
    "width_nm"?: number;
  }): unknown;
  "pcb.route_circular_guide"(options: {
    "board": string;
    "clearance_nm": number;
    "clockwise"?: boolean;
    "dry_run"?: boolean;
    "expected_revision": number;
    "from": {
      "x_nm": number;
      "y_nm": number;
    };
    "guide": ({
      "drawing"?: never;
      "footprint": string;
      "index": number;
      "kind": ("hole" | "artwork");
    } | {
      "drawing": string;
      "footprint"?: never;
      "index"?: never;
      "kind": "drawing";
    });
    "inside"?: boolean;
    "layer": string;
    "prefix"?: {
      "corner_radius_nm"?: number;
      "layer": string;
      "layer_changes"?: Array<{
        "at": number;
        "layer": string;
      }>;
      "merge_same_net"?: boolean;
      "points": Array<{
        "x_nm": number;
        "y_nm": number;
      }>;
      "replacements"?: Array<{
        "points": Array<{
          "x_nm": number;
          "y_nm": number;
        }>;
        "track": string;
      }>;
      "segment_widths_nm"?: Array<number>;
      "via_diameter_nm"?: number;
      "via_drill_nm"?: number;
      "via_moves"?: Array<{
        "at": {
          "x_nm": number;
          "y_nm": number;
        };
        "via": string;
      }>;
      "width_nm"?: number;
    };
    "to": {
      "x_nm": number;
      "y_nm": number;
    };
    "width_nm": number;
  }): unknown;
  "pcb.route_pair"(options: {
    "board"?: string;
    "centerline": Array<{
      "x_nm": number;
      "y_nm": number;
    }>;
    "corner_radius_nm"?: number;
    "dry_run"?: boolean;
    "end_converge"?: ("pads" | "pair");
    "end_negative"?: {
      "at"?: {
        "x_nm": number;
        "y_nm": number;
      };
      "footprint": string;
      "pad": string;
    };
    "end_positive"?: {
      "at"?: {
        "x_nm": number;
        "y_nm": number;
      };
      "footprint": string;
      "pad": string;
    };
    "expected_revision": number;
    "gap_nm": number;
    "layer": string;
    "layer_changes"?: Array<{
      "at": number;
      "layer": string;
    }>;
    "pair": string;
    "sideways_steps"?: Array<{
      "at": number;
      "early"?: boolean;
    }>;
    "start_converge"?: ("pads" | "pair");
    "start_negative": {
      "at"?: {
        "x_nm": number;
        "y_nm": number;
      };
      "footprint": string;
      "pad": string;
    };
    "start_positive": {
      "at"?: {
        "x_nm": number;
        "y_nm": number;
      };
      "footprint": string;
      "pad": string;
    };
    "via_diameter_nm"?: number;
    "via_drill_nm"?: number;
    "width_nm": number;
  }): unknown;
  "pcb.route_quality_report"(options: {
    "board"?: string;
    "limit"?: number;
    "region"?: {
      "max_x_nm": number;
      "max_y_nm": number;
      "min_x_nm": number;
      "min_y_nm": number;
    };
    "target"?: ({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    });
  }): unknown;
  "pcb.route_radius"(options: {
    "board": string;
    "clockwise"?: boolean;
    "dry_run"?: boolean;
    "expected_revision": number;
    "layer": string;
    "radius_nm": number;
    "start": {
      "x_nm": number;
      "y_nm": number;
    };
    "tangent": {
      "x_nm": number;
      "y_nm": number;
    };
    "toward": {
      "x_nm": number;
      "y_nm": number;
    };
    "width_nm": number;
  }): unknown;
  "pcb.route_rules"(options: {
    "at": {
      "x_nm": number;
      "y_nm": number;
    };
    "board"?: string;
    "layer"?: string;
  }): unknown;
  "pcb.set_arc_tracks"(options: {
    "arcs": Array<{
      "center": {
        "x_nm": number;
        "y_nm": number;
      };
      "connected_to_pad"?: unknown;
      "direction": ("clockwise" | "counterclockwise");
      "end": {
        "x_nm": number;
        "y_nm": number;
      };
      "geometry_error"?: unknown;
      "id": string;
      "layer": string;
      "net"?: unknown;
      "net_id"?: unknown;
      "net_status"?: unknown;
      "start": {
        "x_nm": number;
        "y_nm": number;
      };
      "width_nm": number;
    }>;
    "board": string;
    "dry_run"?: boolean;
    "expected_revision": number;
  }): unknown;
  "pcb.set_assembly_profile"(options: {
    "content": (null | {
      "bottom_side"?: ("viewed_from_top" | "viewed_from_bottom");
      "corrections"?: Array<({
        "centroid"?: {
          "x_nm": number;
          "y_nm": number;
        };
        "definition": string;
        "library": string;
        "rotation"?: number;
      } & ({
        "rotation": number;
      } | {
        "centroid": {
          "x_nm": number;
          "y_nm": number;
        };
      }))>;
      "name": string;
      "provenance": ({
        "kind": "authored";
        "source"?: never;
      } | {
        "kind": "imported";
        "source": string;
      });
      "revision": number;
      "vendor"?: string;
    });
    "expected_revision": number;
    "profile"?: string;
  }): unknown;
  "pcb.set_board_setup"(options: {
    "board"?: string;
    "expected_revision": number;
    "plan_token"?: string;
    "reference_intent"?: {
      "plane_defaults"?: Array<{
        "layer": string;
        "net": string;
      }>;
      "profiles"?: Array<{
        "id": string;
        "name": string;
        "signals": Array<({
          "above"?: {
            "layer": string;
            "net": string;
          };
          "below"?: {
            "layer": string;
            "net": string;
          };
          "signal_layer": string;
        } & ({
          "above": {
            "layer": string;
            "net": string;
          };
        } | {
          "below": {
            "layer": string;
            "net": string;
          };
        }))>;
      }>;
    };
    "resolve_existing_footprints"?: boolean;
    "review_reference_bindings"?: Array<({
      "kind": "plane_default";
      "layer": string;
      "profile"?: never;
      "side"?: never;
      "signal_layer"?: never;
    } | {
      "kind": "profile_side";
      "layer"?: never;
      "profile": string;
      "side": ("above" | "below");
      "signal_layer": string;
    })>;
    "setup": {
      "layers": Array<{
        "id": string;
        "name": string;
        "purpose": ("copper" | "mask" | "paste" | "silkscreen" | "adhesive" | "fabrication" | "courtyard" | "outline" | "mechanical" | "user");
        "side"?: ("front" | "back");
      }>;
      "materials"?: Array<{
        "cte"?: Array<{
          "axis"?: ("x" | "y" | "z");
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "cte_ppb_per_k": number;
          "from_milli_c"?: number;
          "method"?: string;
          "region"?: ("below_tg" | "above_tg");
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "to_milli_c"?: number;
        }>;
        "cti"?: Array<({
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "cti_v"?: number;
          "material_group"?: ("I" | "II" | "IIIa" | "IIIb");
          "method"?: string;
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
        } & ({
          "cti_v": number;
        } | {
          "material_group": ("I" | "II" | "IIIa" | "IIIb");
        }))>;
        "dielectric"?: Array<({
          "axis"?: ("x" | "y" | "z");
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "df_millionths"?: number;
          "dk_millionths"?: number;
          "frequency_hz"?: number;
          "glass_construction"?: string;
          "method"?: string;
          "resin_content_ppm"?: number;
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "specimen_thickness_nm"?: number;
          "temperature_milli_c"?: number;
          "value_kind"?: ("test" | "design");
        } & ({
          "dk_millionths": number;
        } | {
          "df_millionths": number;
        }))>;
        "dielectric_strength"?: Array<{
          "axis"?: ("x" | "y" | "z");
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "breakdown_v": number;
          "method"?: string;
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "specimen_thickness_nm": number;
        }>;
        "family"?: string;
        "id": string;
        "manufacturer"?: string;
        "name": string;
        "product"?: string;
        "revision": number;
        "source"?: {
          "document": string;
          "locator"?: string;
          "revision"?: string;
        };
        "tg"?: Array<{
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "method": ("dsc" | "tma" | "dma");
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "temperature_milli_c": number;
          "test_standard"?: string;
        }>;
        "thermal_conductivity"?: Array<{
          "axis"?: ("x" | "y" | "z");
          "basis": ("typical" | "minimum" | "maximum" | "measured");
          "conductivity_mw_per_m_k": number;
          "method"?: string;
          "source": {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "temperature_milli_c"?: number;
        }>;
      }>;
      "stackup": {
        "back_solder_mask"?: {
          "df_millionths"?: number;
          "dk_millionths": number;
          "material"?: string;
          "source"?: {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "thickness_nm": number;
        };
        "declared_minimum_thickness_nm"?: number;
        "finished_thickness_nm"?: number;
        "finished_thickness_tolerance_nm"?: number;
        "front_solder_mask"?: {
          "df_millionths"?: number;
          "dk_millionths": number;
          "material"?: string;
          "source"?: {
            "document": string;
            "locator"?: string;
            "revision"?: string;
          };
          "thickness_nm": number;
        };
        "id": string;
        "layer_groups"?: Array<{
          "id": string;
          "layers": Array<string>;
          "name": string;
        }>;
        "strata": Array<({
          "base_copper"?: {
            "thickness_nm"?: number;
            "weight_milli_oz"?: number;
          };
          "construction"?: never;
          "id"?: never;
          "kind": "copper";
          "layer": string;
          "material"?: never;
          "role"?: ("signal" | "plane" | "mixed");
          "thickness_basis"?: ("nominal" | "minimum");
          "thickness_nm"?: number;
          "thickness_tolerance_nm"?: number;
        } | {
          "base_copper"?: never;
          "construction"?: ({
            "glass_construction"?: string;
            "kind": "core";
            "material"?: {
              "id": string;
              "revision": number;
            };
            "plies"?: never;
          } | {
            "glass_construction"?: never;
            "kind": "prepreg";
            "material"?: never;
            "plies": Array<{
              "glass_style"?: string;
              "id": string;
              "material"?: {
                "id": string;
                "revision": number;
              };
              "nominal_thickness_nm"?: number;
              "resin_content_ppm"?: number;
            }>;
          });
          "id": string;
          "kind": "dielectric";
          "layer"?: never;
          "material"?: string;
          "role"?: never;
          "thickness_basis"?: never;
          "thickness_nm"?: number;
          "thickness_tolerance_nm"?: number;
        })>;
      };
    };
    "silkscreen"?: {
      "pad_clearance_nm": number;
      "stroke_width_nm": number;
      "text_height_nm": number;
      "text_readability"?: ("off" | "bottom_or_right" | "bottom_or_left");
    };
  }): unknown;
  "pcb.set_copper_locked"(options: {
    "board": string;
    "expected_revision": number;
    "locked": boolean;
    "tracks"?: Array<string>;
    "vias"?: Array<string>;
  }): unknown;
  "pcb.set_dimension_follow"(options: {
    "board"?: string;
    "expected_revision": number;
    "mode": ("least_movement" | "keep_layout");
  }): unknown;
  "pcb.set_drawing"(options: {
    "arcs"?: Array<{
      "center": {
        "x_nm": number;
        "y_nm": number;
      };
      "direction": ("clockwise" | "counterclockwise");
      "edge": number;
    }>;
    "board"?: string;
    "closed": boolean;
    "code"?: {
      "content": string;
      "error_correction"?: ("low" | "medium" | "quartile" | "high");
      "inverted"?: boolean;
      "mirrored"?: boolean;
      "module_nm": number;
      "rotation_deg"?: (0 | 90 | 180 | 270);
      "symbology": "qr";
    };
    "drawing": string;
    "expected_revision": number;
    "filled"?: boolean;
    "points": Array<{
      "x_nm": number;
      "y_nm": number;
    }>;
    "stroke_nm"?: number;
    "text"?: {
      "content": string;
      "height_nm": number;
      "horizontal": ("start" | "middle" | "end");
      "mirrored": boolean;
      "rotation_mdeg": number;
      "vertical": ("top" | "middle" | "bottom");
      "width_nm": number;
    };
  }): unknown;
  "pcb.set_footprint_reference_offset"(options: {
    "board"?: string;
    "expected_revision": number;
    "footprint": string;
    "offset": {
      "x_nm": number;
      "y_nm": number;
    };
  }): unknown;
  "pcb.set_footprint_reference_settings"(options: ({
    "board"?: string;
    "expected_revision": number;
    "footprints": Array<string>;
    "reset"?: Array<("visible" | "font" | "size" | "rotation" | "align")>;
    "set"?: {
      "align"?: ("start" | "middle" | "end");
      "font"?: ("pcbcraft-technical-1" | "pcbcraft-stroke-1");
      "height_nm"?: number;
      "rotation"?: number;
      "stroke_width_nm"?: number;
      "visible"?: boolean;
    };
  } & ({
    "set": {
      "align"?: ("start" | "middle" | "end");
      "font"?: ("pcbcraft-technical-1" | "pcbcraft-stroke-1");
      "height_nm"?: number;
      "rotation"?: number;
      "stroke_width_nm"?: number;
      "visible"?: boolean;
    };
  } | {
    "reset": Array<("visible" | "font" | "size" | "rotation" | "align")>;
  }))): unknown;
  "pcb.set_footprint_reference_text"(options: {
    "appearance": ({
      "align"?: ("start" | "middle" | "end");
      "font"?: ("pcbcraft-technical-1" | "pcbcraft-stroke-1");
      "rotation"?: number;
      "size"?: {
        "height_nm": number;
        "stroke_width_nm": number;
      };
      "text"?: string;
      "visible"?: boolean;
    } | null);
    "board"?: string;
    "expected_revision": number;
    "footprint": string;
    "offset"?: {
      "x_nm": number;
      "y_nm": number;
    };
  }): unknown;
  "pcb.set_footprint_transform"(options: {
    "board"?: string;
    "drag_tracks"?: boolean;
    "dry_run"?: boolean;
    "expected_revision": number;
    "footprint": string;
    "rotation": number;
    "side"?: ("front" | "back");
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "pcb.set_outline_dimension"(options: {
    "anchor"?: ("start" | "end");
    "board"?: string;
    "dimension": ("edge_length" | "width" | "height" | "corner");
    "drawing": string;
    "dry_run"?: boolean;
    "edge"?: number;
    "expected_revision": number;
    "value_nm"?: number;
    "vertex"?: number;
    "x_nm"?: number;
    "y_nm"?: number;
  }): unknown;
  "pcb.set_outline_from_drawings"(options: {
    "board"?: string;
    "drawings": Array<string>;
    "dry_run"?: boolean;
    "expected_revision": number;
    "layer"?: string;
  }): unknown;
  "pcb.set_output_recipe"(options: {
    "content": (null | ({
      "assembly_layers"?: boolean;
      "assembly_profile"?: {
        "profile": string;
        "revision": number;
      };
      "board": string;
      "drill": boolean;
      "file_stem": string;
      "gerber_layers": Array<string>;
      "name": string;
      "origin"?: ({
        "kind": "board_zero";
        "x_nm"?: never;
        "y_nm"?: never;
      } | {
        "kind": "outline_lower_left";
        "x_nm"?: never;
        "y_nm"?: never;
      } | {
        "kind": "point";
        "x_nm": number;
        "y_nm": number;
      });
      "panel"?: {
        "columns": number;
        "fiducials"?: Array<Array<number>>;
        "min_gap_nm"?: number;
        "rails_nm"?: Array<number>;
        "rotations"?: Array<(0 | 90 | 180 | 270)>;
        "rows": number;
        "spacing_nm": number;
        "tooling_holes"?: Array<Array<number>>;
      };
      "placement_columns"?: Array<{
        "field": ("reference" | "value" | "footprint" | "x_mm" | "y_mm" | "rotation_deg" | "side" | "component_id");
        "title"?: string;
      }>;
      "test_netlist"?: boolean;
      "units": ("mm" | "in");
    } & ({
      "drill"?: true;
    } | {
      "gerber_layers"?: Array<string>;
    })));
    "expected_revision": number;
    "recipe": string;
  }): unknown;
  "pcb.set_pad_properties"(options: {
    "board"?: string;
    "expected_revision": number;
    "footprint": string;
    "pad": string;
    "properties": (object | null);
  }): unknown;
  "pcb.set_placement_origin"(options: {
    "board": string;
    "expected_revision": number;
    "origin": (null | {
      "kind": "board_zero";
      "x_nm"?: never;
      "y_nm"?: never;
    } | {
      "kind": "outline_lower_left";
      "x_nm"?: never;
      "y_nm"?: never;
    } | {
      "kind": "point";
      "x_nm": number;
      "y_nm": number;
    });
  }): unknown;
  "pcb.set_property"(options: {
    "board"?: string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "ids": Array<string>;
    "max_objects"?: number;
    "property": ("width_nm" | "diameter_nm" | "drill_nm" | "locked");
    "value": (number | boolean);
  }): unknown;
  "pcb.set_removal_limit"(options: {
    "board"?: string;
    "expected_revision": number;
    "limit": number;
  }): unknown;
  "pcb.set_rules"(options: {
    "board": string;
    "expected_revision": number;
    "hole_spacing"?: {
      "hole_to_copper_nm"?: number;
      "hole_to_hole_nm"?: number;
    };
    "max_non_plated_drill_nm"?: number;
    "max_non_plated_slot_width_nm"?: number;
    "max_plated_drill_nm"?: number;
    "max_plated_slot_width_nm"?: number;
    "min_non_plated_drill_nm"?: number;
    "min_non_plated_slot_width_nm"?: number;
    "min_plated_drill_nm"?: number;
    "min_plated_slot_width_nm"?: number;
    "parallel_runs"?: Array<{
      "classes": Array<(null | string)>;
      "gap_nm": number;
      "layers": ("same" | "neighboring");
      "length_nm": number;
    }>;
    "rules": (null | {
      "clearance_nm": number;
      "edge_clearance_nm": number;
      "max_non_plated_drill_nm"?: number;
      "max_non_plated_slot_width_nm"?: number;
      "max_plated_drill_nm"?: number;
      "max_plated_slot_width_nm"?: number;
      "max_via_diameter_nm": number;
      "max_via_drill_nm": number;
      "min_annular_ring_nm": number;
      "min_non_plated_drill_nm"?: number;
      "min_non_plated_slot_width_nm"?: number;
      "min_plated_drill_nm"?: number;
      "min_plated_slot_width_nm"?: number;
      "min_track_width_nm": number;
      "min_via_diameter_nm": number;
      "min_via_drill_nm": number;
      "preferred_track_width_nm": number;
      "preferred_via_diameter_nm": number;
      "preferred_via_drill_nm": number;
    });
    "solder_mask"?: {
      "min_mask_sliver_nm"?: number;
    };
  }): unknown;
  "pcb.set_silkscreen"(options: {
    "board"?: string;
    "expected_revision": number;
    "settings": {
      "pad_clearance_nm": number;
      "stroke_width_nm": number;
      "text_height_nm": number;
      "text_readability"?: ("off" | "bottom_or_right" | "bottom_or_left");
    };
  }): unknown;
  "pcb.set_test_point"(options: {
    "board": string;
    "expected_revision": number;
    "purpose": ("assembly" | "fabrication");
    "sides": ("top" | "bottom" | "both" | null);
    "target": ({
      "footprint": string;
      "kind": "pad";
      "pad": string;
      "via"?: never;
    } | {
      "footprint"?: never;
      "kind": "via";
      "pad"?: never;
      "via": string;
    });
  }): unknown;
  "pcb.set_track_width"(options: {
    "board"?: string;
    "expected_revision": number;
    "tracks": Array<string>;
    "width_nm": number;
  }): unknown;
  "pcb.set_via_net"(options: {
    "automatic"?: boolean;
    "board"?: string;
    "expected_revision": number;
    "target"?: ({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    });
    "vias": Array<string>;
  }): unknown;
  "pcb.set_via_protection"(options: {
    "board": string;
    "board_default"?: boolean;
    "expected_revision": number;
    "protection": ("open" | "tented_top" | "tented_bottom" | "tented" | "plugged" | "filled" | "filled_capped" | null);
    "vias"?: Array<string>;
  }): unknown;
  "pcb.set_via_size"(options: {
    "board"?: string;
    "expected_revision": number;
    "via_diameter_nm": number;
    "via_drill_nm": number;
    "vias": Array<string>;
  }): unknown;
  "pcb.set_via_span"(options: {
    "board"?: string;
    "expected_revision": number;
    "span": ({
      "end": string;
      "start": string;
    } | null);
    "vias": Array<string>;
  }): unknown;
  "pcb.set_via_stitch_group"(options: ({
    "board": string;
    "clear"?: boolean;
    "expected_revision": number;
    "group"?: string;
    "vias": Array<string>;
  } & ({
    "clear"?: never;
    "group": string;
  } | {
    "clear": true;
    "group"?: never;
  }))): unknown;
  "pcb.set_zone"(options: {
    "board"?: string;
    "expected_revision": number;
    "holes"?: Array<Array<{
      "x_nm": number;
      "y_nm": number;
    }>>;
    "layer"?: string;
    "layers"?: Array<string>;
    "net"?: string;
    "options"?: {
      "clearance_nm"?: number;
      "connection": ("thermal" | "solid" | "none");
      "hatch"?: {
        "angle_mdeg"?: number;
        "gap_nm": number;
        "line_width_nm": number;
      };
      "min_island_area_nm2": number;
      "min_unconnected_island_area_nm2"?: number;
      "min_width_nm"?: (0 | number);
      "priority": number;
      "remove_unconnected_islands"?: boolean;
      "spoke_width_nm": number;
      "thermal_gap_nm": number;
    };
    "outline_tie"?: (null | {
      "pullback_nm": number;
    });
    "points"?: Array<{
      "x_nm": number;
      "y_nm": number;
    }>;
    "target"?: ({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    });
    "zone": string;
  }): unknown;
  "pcb.solve_routed_net"(options: {
    "board"?: string;
    "cover"?: ("none" | {
      "dk_millionths": number;
      "thickness_nm": number;
    });
    "limit"?: number;
    "mode"?: "single";
    "offset"?: number;
    "profile"?: string;
    "search_nm"?: number;
    "selector"?: {
      "axis"?: ("x" | "y" | "z");
      "basis"?: ("typical" | "minimum" | "maximum" | "measured");
      "frequency_hz"?: number;
      "method"?: string;
      "report_index"?: number;
      "value_kind"?: ("test" | "design");
    };
    "target": ({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    });
  }): unknown;
  "pcb.split_zone"(options: ({
    "board"?: string;
    "by_layer"?: boolean;
    "expected_revision": number;
    "line"?: Array<{
      "x_nm": number;
      "y_nm": number;
    }>;
    "zone": string;
  } & ({
    "by_layer"?: never;
    "line": Array<{
      "x_nm": number;
      "y_nm": number;
    }>;
  } | {
    "by_layer": true;
    "line"?: never;
  }))): unknown;
  "pcb.stitch_zones"(options: {
    "board": string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "group": string;
    "pitch_nm": number;
    "via_diameter_nm"?: number;
    "via_drill_nm"?: number;
    "zones": Array<string>;
  }): unknown;
  "pcb.straighten_tracks"(options: ({
    "board"?: string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "target"?: ({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    });
    "tracks"?: Array<string>;
  } & ({
    "target"?: never;
    "tracks": Array<string>;
  } | {
    "target": ({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    });
    "tracks"?: never;
  }))): unknown;
  "pcb.subtract_from_zone"(options: {
    "board"?: string;
    "expected_revision": number;
    "points": Array<{
      "x_nm": number;
      "y_nm": number;
    }>;
    "zone": string;
  }): unknown;
  "pcb.swap_footprints"(options: {
    "board"?: string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "footprints": Array<string>;
  }): unknown;
  "pcb.tidy_footprint_references"(options: {
    "board"?: string;
    "expected_revision": number;
    "footprints": Array<string>;
    "include_moved"?: boolean;
  }): unknown;
  "pcb.transform_arc_tracks"(options: {
    "anchor"?: {
      "x_nm": number;
      "y_nm": number;
    };
    "arcs": Array<string>;
    "board": string;
    "dry_run"?: boolean;
    "dx_nm"?: number;
    "dy_nm"?: number;
    "expected_revision": number;
    "mirror"?: ("horizontal" | "vertical");
    "rotation"?: (0 | 90 | 180 | 270);
  }): unknown;
  "pcb.tune_pair_length"(options: ({
    "add_length_nm"?: number;
    "amplitude_max_nm": number;
    "amplitude_min_nm"?: number;
    "at_most"?: boolean;
    "board"?: string;
    "chamfer_nm"?: number;
    "dry_run"?: boolean;
    "expected_revision": number;
    "group"?: string;
    "layout"?: ("spread" | "packed");
    "member"?: {
      "kind": "pair";
      "pair": string;
    };
    "negative_track": string;
    "pair": string;
    "positive_track": string;
    "side"?: ("left" | "right" | "both");
    "spacing_nm"?: number;
    "target_length_nm"?: number;
  } & ({
    "add_length_nm": number;
    "group"?: never;
    "member"?: never;
    "target_length_nm"?: never;
  } | {
    "add_length_nm"?: never;
    "group"?: never;
    "member"?: never;
    "target_length_nm": number;
  } | {
    "add_length_nm"?: never;
    "group": string;
    "member": {
      "kind": "pair";
      "pair": string;
    };
    "target_length_nm"?: never;
  }))): unknown;
  "pcb.tune_track_length"(options: ({
    "add_length_nm"?: number;
    "amplitude_max_nm": number;
    "amplitude_min_nm"?: number;
    "at_most"?: boolean;
    "board"?: string;
    "chamfer_nm"?: number;
    "dry_run"?: boolean;
    "expected_revision": number;
    "from"?: {
      "footprint": string;
      "pad": string;
    };
    "from_nm"?: number;
    "group"?: string;
    "layout"?: ("spread" | "packed");
    "member"?: ({
      "from"?: never;
      "kind": "net";
      "net": string;
      "to"?: never;
    } | {
      "from": {
        "footprint": string;
        "pad": string;
      };
      "kind": "path";
      "net"?: never;
      "to": {
        "footprint": string;
        "pad": string;
      };
    });
    "side"?: ("left" | "right" | "both");
    "spacing_nm"?: number;
    "target"?: ({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    });
    "target_length_nm"?: number;
    "to"?: {
      "footprint": string;
      "pad": string;
    };
    "to_nm"?: number;
    "track"?: string;
  } & ({
    "add_length_nm": number;
    "from"?: never;
    "group"?: never;
    "member"?: never;
    "target"?: never;
    "target_length_nm"?: never;
    "to"?: never;
  } | {
    "add_length_nm"?: never;
    "group"?: never;
    "member"?: never;
    "target": ({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    });
    "target_length_nm": number;
  } | {
    "add_length_nm"?: never;
    "from"?: never;
    "group": string;
    "member": ({
      "from"?: never;
      "kind": "net";
      "net": string;
      "to"?: never;
    } | {
      "from": {
        "footprint": string;
        "pad": string;
      };
      "kind": "path";
      "net"?: never;
      "to": {
        "footprint": string;
        "pad": string;
      };
    });
    "target"?: never;
    "target_length_nm"?: never;
    "to"?: never;
  }))): unknown;
  "pcb.unfill_zones"(options: {
    "board"?: string;
  }): unknown;
  "pcb.unroute_connection"(options: {
    "board": string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "from": {
      "footprint": string;
      "pad": string;
    };
    "to": {
      "footprint": string;
      "pad": string;
    };
  }): unknown;
  "pcb.unroute_part"(options: {
    "board": string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "footprint": string;
  }): unknown;
  "pcb.voltage_drop_context"(options: {
    "board": string;
    "track": string;
  }): unknown;
  "pcb.waive_finding"(options: {
    "board": string;
    "expected_revision": number;
    "finding": OpenRecord<{
      "at": {
        "x_nm": number;
        "y_nm": number;
      };
      "items": Array<string>;
      "kind": ("zone_disconnected" | "thermal_spokes" | "short" | "clearance" | "track_width" | "via_diameter" | "via_drill" | "plated_drill" | "plated_slot_width" | "non_plated_drill" | "non_plated_slot_width" | "annular_ring" | "hole_to_hole" | "hole_to_copper" | "unconnected" | "outside_board" | "edge_clearance" | "courtyard_overlap" | "silkscreen_clearance" | "solder_mask_bridge" | "mask_sliver" | "parallel_run" | "decoupling_distance" | "rule_area" | "jumper_nets");
      "measure"?: {
        "crosses"?: boolean;
        "gap_limit"?: number;
        "layer"?: string;
        "limit": number;
        "value": number;
      };
    }>;
    "reason": string;
    "replaces"?: string;
  }): unknown;
  "pcb.widen_necks"(options: {
    "board"?: string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "target"?: ({
      "anchor"?: never;
      "kind": "persistent";
      "net": string;
      "project": string;
      "scope": {
        "id": string;
        "kind": ("schematic" | "board");
      };
    } | {
      "anchor": {
        "kind": ("label" | "port" | "terminal");
        "object": number;
        "occurrence": string;
        "project": string;
        "scope": {
          "id": string;
          "kind": ("board" | "schematic");
        };
        "terminal": string;
      };
      "kind": "derived";
      "net"?: never;
      "project"?: never;
      "scope"?: never;
    });
    "tracks"?: Array<string>;
  }): unknown;
  "project.adopt_lifecycle"(options: {
    "assertion": string;
    "assertion_revision": number;
    "digest": string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "library": string;
    "policy"?: {
      "scheme": {
        "id": string;
        "library": string;
        "revision": number;
      };
      "states": Array<{
        "disposition": ("draft" | "released" | "deprecated" | "obsolete");
        "id": string;
        "label": string;
      }>;
    };
  }): unknown;
  "project.bom"(options: {
    "grouped"?: boolean;
    "variant"?: (null | string);
  }): unknown;
  "project.check_bom"(options: {
    "required_fields"?: Array<string>;
    "severity"?: {
      "field.required"?: ("error" | "warning" | "off");
      "package.mismatch"?: ("error" | "warning" | "off");
      "part_number.conflict"?: ("error" | "warning" | "off");
      "part_number.missing"?: ("error" | "warning" | "off");
    };
    "variant"?: (null | string);
  }): unknown;
  "project.compare_bom"(options: {
    "before_bom"?: string;
    "before_variant"?: (null | string);
    "format"?: ("csv" | "tsv" | "xlsx" | "html");
    "variant"?: (null | string);
  }): unknown;
  "project.compare_netlist"(options: ({
    "inputs"?: Array<("open" | {
      "netlist": string;
    })>;
    "netlist"?: string;
    "pin_map"?: Array<{
      "reference": {
        "part": string;
        "terminal": string;
      };
      "twin": {
        "part": string;
        "terminal": string;
      };
    }>;
    "report"?: ("summary" | "full");
  } & ({
    "inputs"?: never;
    "netlist": string;
  } | {
    "inputs": Array<("open" | {
      "netlist": string;
    })>;
    "netlist"?: never;
  }))): unknown;
  "project.create_variant"(options: {
    "expected_revision": number;
    "name": string;
    "variant": string;
  }): unknown;
  "project.delete_variant"(options: {
    "expected_revision": number;
    "variant": string;
  }): unknown;
  "project.export_bom"(options: {
    "format": ("csv" | "tsv" | "xlsx" | "html");
    "grouped"?: boolean;
    "variant"?: (null | string);
  }): unknown;
  "project.export_netlist"(options: {
    "dry_run"?: boolean;
  }): unknown;
  "project.export_variant_matrix"(options: Record<string, never>): unknown;
  "project.import_altium_schematic"(options: {
    "name"?: string;
    "text": string;
  }): unknown;
  "project.import_easyeda_board"(options: ({
    "archive"?: string;
    "name"?: string;
    "text"?: string;
  } & ({
    "archive"?: never;
    "text": string;
  } | {
    "archive": string;
    "text"?: never;
  }))): unknown;
  "project.import_kicad_schematic"(options: {
    "name"?: string;
    "text": string;
  }): unknown;
  "project.inspect_lifecycle"(options: Record<string, never>): unknown;
  "project.inspect_variants"(options: Record<string, never>): unknown;
  "project.new"(options: {
    "create_board"?: boolean;
    "name"?: string;
  }): unknown;
  "project.page_references"(options: {
    "sheet"?: string;
  }): unknown;
  "project.rename"(options: {
    "name": string;
  }): unknown;
  "project.rename_variant"(options: {
    "expected_revision": number;
    "name": string;
    "variant": string;
  }): unknown;
  "project.set_model_storage"(options: {
    "default"?: ("link" | "embed");
    "expected_revision": number;
    "models"?: Array<{
      "mode": ("link" | "embed" | null);
      "model": {
        "id": string;
        "library": string;
        "revision": number;
      };
    }>;
  }): unknown;
  "project.set_page_references"(options: {
    "expected_revision": number;
    "limit"?: number;
    "show": boolean;
  }): unknown;
  "project.set_variant_overrides"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "overrides": Record<string, (null | Record<string, (string | null)>)>;
    "variant": string;
  }): unknown;
  "project.set_variant_population"(options: {
    "expected_revision": number;
    "population": Record<string, (boolean | null)>;
    "variant": string;
  }): unknown;
  "project.set_variant_substitution"(options: {
    "component": string;
    "dry_run"?: boolean;
    "expected_revision": number;
    "substitute": (null | {
      "definition": string;
      "definition_digest": string;
      "definition_revision": number;
      "library": string;
      "manufacturer"?: (null | {
        "id": string;
        "library": string;
        "revision": number;
      });
      "manufacturer_digest"?: string;
      "package"?: string;
    });
    "variant": string;
  }): unknown;
  "rules.create"(options: {
    "definition": ({
      "enabled"?: {
        "full": boolean;
        "live": boolean;
      };
      "kind"?: ("clearance_nm" | "min_track_width_nm" | "edge_clearance_nm" | "min_annular_ring_nm" | "min_via_diameter_nm" | "max_via_diameter_nm" | "min_via_drill_nm" | "max_via_drill_nm" | "preferred_track_width_nm" | "preferred_via_diameter_nm" | "preferred_via_drill_nm");
      "name": string;
      "priority"?: number;
      "rule_set"?: string;
      "scope"?: {
        "boards"?: Array<string>;
        "class_pair"?: Array<string>;
        "net_classes"?: Array<string>;
        "nets"?: Array<string>;
      };
      "value_nm"?: number;
      "values"?: {
        "clearance_nm"?: number;
        "edge_clearance_nm"?: number;
        "max_via_diameter_nm"?: number;
        "max_via_drill_nm"?: number;
        "min_annular_ring_nm"?: number;
        "min_track_width_nm"?: number;
        "min_via_diameter_nm"?: number;
        "min_via_drill_nm"?: number;
        "preferred_track_width_nm"?: number;
        "preferred_via_diameter_nm"?: number;
        "preferred_via_drill_nm"?: number;
      };
    } & ({
      "enabled"?: never;
      "kind"?: never;
      "priority"?: never;
      "rule_set"?: never;
      "scope"?: never;
      "value_nm"?: never;
      "values": {
        "clearance_nm"?: number;
        "edge_clearance_nm"?: number;
        "max_via_diameter_nm"?: number;
        "max_via_drill_nm"?: number;
        "min_annular_ring_nm"?: number;
        "min_track_width_nm"?: number;
        "min_via_diameter_nm"?: number;
        "min_via_drill_nm"?: number;
        "preferred_track_width_nm"?: number;
        "preferred_via_diameter_nm"?: number;
        "preferred_via_drill_nm"?: number;
      };
    } | {
      "enabled": {
        "full": boolean;
        "live": boolean;
      };
      "kind": ("clearance_nm" | "min_track_width_nm" | "edge_clearance_nm" | "min_annular_ring_nm" | "min_via_diameter_nm" | "max_via_diameter_nm" | "min_via_drill_nm" | "max_via_drill_nm" | "preferred_track_width_nm" | "preferred_via_diameter_nm" | "preferred_via_drill_nm");
      "priority": number;
      "rule_set"?: never;
      "scope": {
        "boards"?: Array<string>;
        "class_pair"?: Array<string>;
        "net_classes"?: Array<string>;
        "nets"?: Array<string>;
      };
      "value_nm": number;
      "values"?: never;
    } | {
      "enabled": {
        "full": boolean;
        "live": boolean;
      };
      "kind": ("clearance_nm" | "min_track_width_nm" | "edge_clearance_nm" | "min_annular_ring_nm" | "min_via_diameter_nm" | "max_via_diameter_nm" | "min_via_drill_nm" | "max_via_drill_nm" | "preferred_track_width_nm" | "preferred_via_diameter_nm" | "preferred_via_drill_nm");
      "priority": number;
      "rule_set": string;
      "scope": {
        "boards"?: Array<string>;
        "class_pair"?: Array<string>;
        "net_classes"?: Array<string>;
        "nets"?: Array<string>;
      };
      "value_nm"?: never;
      "values"?: never;
    }));
    "expected_revision": number;
  }): unknown;
  "rules.diff"(options: {
    "after": OpenRecord<{
      "format": ("pcbcraft-rule-set/1" | "pcbcraft-rule-set/2" | "pcbcraft-rule-set/3");
      "name": unknown;
      "source_board": unknown;
    }>;
    "before": OpenRecord<{
      "format": ("pcbcraft-rule-set/1" | "pcbcraft-rule-set/2" | "pcbcraft-rule-set/3");
      "name": unknown;
      "source_board": unknown;
    }>;
  }): unknown;
  "rules.export_csv"(options: {
    "board"?: string;
    "name"?: string;
  }): unknown;
  "rules.export_set"(options: {
    "board"?: string;
    "name"?: string;
  }): unknown;
  "rules.export_template"(options: {
    "board"?: string;
  }): unknown;
  "rules.import_csv"(options: {
    "acceptance": string;
    "apply_looser_limits"?: boolean;
    "board"?: string;
    "csv": string;
    "expected_revision": number;
    "remove_missing"?: boolean;
  }): unknown;
  "rules.import_set"(options: {
    "acceptance": string;
    "apply_looser_limits"?: boolean;
    "board"?: string;
    "document": OpenRecord<{
      "format": ("pcbcraft-rule-set/1" | "pcbcraft-rule-set/2" | "pcbcraft-rule-set/3");
      "name": unknown;
      "source_board": unknown;
    }>;
    "expected_revision": number;
    "remove_missing"?: boolean;
  }): unknown;
  "rules.inspect"(options: {
    "resolve"?: {
      "board": string;
      "kind": ("clearance_nm" | "min_track_width_nm" | "edge_clearance_nm" | "min_annular_ring_nm" | "min_via_diameter_nm" | "max_via_diameter_nm" | "min_via_drill_nm" | "max_via_drill_nm" | "preferred_track_width_nm" | "preferred_via_diameter_nm" | "preferred_via_drill_nm");
      "layer"?: string;
      "mode": ("live" | "full");
      "net"?: string;
    };
  }): unknown;
  "rules.kinds"(options: Record<string, never>): unknown;
  "rules.preview_csv_import"(options: {
    "apply_looser_limits"?: boolean;
    "board"?: string;
    "csv": string;
    "remove_missing"?: boolean;
  }): unknown;
  "rules.preview_set_import"(options: {
    "apply_looser_limits"?: boolean;
    "board"?: string;
    "document": OpenRecord<{
      "format": ("pcbcraft-rule-set/1" | "pcbcraft-rule-set/2" | "pcbcraft-rule-set/3");
      "name": unknown;
      "source_board": unknown;
    }>;
    "remove_missing"?: boolean;
  }): unknown;
  "rules.remove"(options: {
    "expected_revision": number;
    "rule": string;
  }): unknown;
  "rules.update"(options: {
    "definition": ({
      "enabled"?: {
        "full": boolean;
        "live": boolean;
      };
      "kind"?: ("clearance_nm" | "min_track_width_nm" | "edge_clearance_nm" | "min_annular_ring_nm" | "min_via_diameter_nm" | "max_via_diameter_nm" | "min_via_drill_nm" | "max_via_drill_nm" | "preferred_track_width_nm" | "preferred_via_diameter_nm" | "preferred_via_drill_nm");
      "name": string;
      "priority"?: number;
      "rule_set"?: string;
      "scope"?: {
        "boards"?: Array<string>;
        "class_pair"?: Array<string>;
        "net_classes"?: Array<string>;
        "nets"?: Array<string>;
      };
      "value_nm"?: number;
      "values"?: {
        "clearance_nm"?: number;
        "edge_clearance_nm"?: number;
        "max_via_diameter_nm"?: number;
        "max_via_drill_nm"?: number;
        "min_annular_ring_nm"?: number;
        "min_track_width_nm"?: number;
        "min_via_diameter_nm"?: number;
        "min_via_drill_nm"?: number;
        "preferred_track_width_nm"?: number;
        "preferred_via_diameter_nm"?: number;
        "preferred_via_drill_nm"?: number;
      };
    } & ({
      "enabled"?: never;
      "kind"?: never;
      "priority"?: never;
      "rule_set"?: never;
      "scope"?: never;
      "value_nm"?: never;
      "values": {
        "clearance_nm"?: number;
        "edge_clearance_nm"?: number;
        "max_via_diameter_nm"?: number;
        "max_via_drill_nm"?: number;
        "min_annular_ring_nm"?: number;
        "min_track_width_nm"?: number;
        "min_via_diameter_nm"?: number;
        "min_via_drill_nm"?: number;
        "preferred_track_width_nm"?: number;
        "preferred_via_diameter_nm"?: number;
        "preferred_via_drill_nm"?: number;
      };
    } | {
      "enabled": {
        "full": boolean;
        "live": boolean;
      };
      "kind": ("clearance_nm" | "min_track_width_nm" | "edge_clearance_nm" | "min_annular_ring_nm" | "min_via_diameter_nm" | "max_via_diameter_nm" | "min_via_drill_nm" | "max_via_drill_nm" | "preferred_track_width_nm" | "preferred_via_diameter_nm" | "preferred_via_drill_nm");
      "priority": number;
      "rule_set"?: never;
      "scope": {
        "boards"?: Array<string>;
        "class_pair"?: Array<string>;
        "net_classes"?: Array<string>;
        "nets"?: Array<string>;
      };
      "value_nm": number;
      "values"?: never;
    } | {
      "enabled": {
        "full": boolean;
        "live": boolean;
      };
      "kind": ("clearance_nm" | "min_track_width_nm" | "edge_clearance_nm" | "min_annular_ring_nm" | "min_via_diameter_nm" | "max_via_diameter_nm" | "min_via_drill_nm" | "max_via_drill_nm" | "preferred_track_width_nm" | "preferred_via_diameter_nm" | "preferred_via_drill_nm");
      "priority": number;
      "rule_set": string;
      "scope": {
        "boards"?: Array<string>;
        "class_pair"?: Array<string>;
        "net_classes"?: Array<string>;
        "nets"?: Array<string>;
      };
      "value_nm"?: never;
      "values"?: never;
    }));
    "expected_revision": number;
    "rule": string;
  }): unknown;
  "schematic.add_hierarchical_label"(options: {
    "direction": ("input" | "output" | "bidirectional" | "tri_state" | "passive");
    "expected_revision": number;
    "name": string;
    "orientation"?: ("right" | "down" | "left" | "up");
    "sheet"?: string;
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "schematic.align_symbols"(options: {
    "allow_connectivity_change"?: boolean;
    "anchor"?: ("first" | "last" | "min" | "max" | "center");
    "at_nm"?: number;
    "auto_heal"?: boolean;
    "axis": ("x" | "y");
    "dry_run"?: boolean;
    "expected_revision": number;
    "grid_nm"?: number;
    "sheet"?: string;
    "symbols": Array<string>;
  }): unknown;
  "schematic.attach_junction"(options: {
    "auto_heal"?: boolean;
    "expected_revision": number;
    "junction": string;
    "sheet"?: string;
    "to": ({
      "at"?: never;
      "junction"?: never;
      "label"?: never;
      "net_label"?: never;
      "sheet_pin"?: never;
      "symbol": string;
      "terminal": string;
      "wire"?: never;
    } | {
      "at"?: never;
      "junction": string;
      "label"?: never;
      "net_label"?: never;
      "sheet_pin"?: never;
      "symbol"?: never;
      "terminal"?: never;
      "wire"?: never;
    } | {
      "at": {
        "x_nm": number;
        "y_nm": number;
      };
      "junction"?: never;
      "label"?: never;
      "net_label"?: never;
      "sheet_pin"?: never;
      "symbol"?: never;
      "terminal"?: never;
      "wire": string;
    } | {
      "at"?: never;
      "junction"?: never;
      "label": string;
      "net_label"?: never;
      "sheet_pin"?: never;
      "symbol"?: never;
      "terminal"?: never;
      "wire"?: never;
    } | {
      "at"?: never;
      "junction"?: never;
      "label"?: never;
      "net_label"?: never;
      "sheet_pin": string;
      "symbol"?: never;
      "terminal"?: never;
      "wire"?: never;
    } | {
      "at"?: never;
      "junction"?: never;
      "label"?: never;
      "net_label": string;
      "sheet_pin"?: never;
      "symbol"?: never;
      "terminal"?: never;
      "wire"?: never;
    });
  }): unknown;
  "schematic.break_wire"(options: {
    "at": {
      "x_nm": number;
      "y_nm": number;
    };
    "expected_revision": number;
    "sheet"?: string;
    "wire": string;
  }): unknown;
  "schematic.capture_block"(options: {
    "expected_revision": number;
    "items"?: {
      "bus_entries"?: Array<string>;
      "buses"?: Array<string>;
      "graphics"?: Array<string>;
      "hierarchical_labels"?: Array<string>;
      "net_labels"?: Array<string>;
      "no_connects"?: Array<({
        "junction"?: never;
        "part": string;
        "terminal": string;
      } | {
        "junction": string;
        "part"?: never;
        "terminal"?: never;
      })>;
      "sheet_pins"?: Array<string>;
      "sheets"?: Array<string>;
      "symbols": Array<string>;
      "texts"?: Array<string>;
      "wires": Array<string>;
    };
    "name": string;
    "objects"?: Array<string>;
    "sheet"?: string;
  }): unknown;
  "schematic.check_no_connects"(options: Record<string, never>): unknown;
  "schematic.check_overlaps"(options: Record<string, never>): unknown;
  "schematic.clean_up_wires"(options: {
    "expected_revision": number;
    "items": {
      "bus_entries"?: Array<string>;
      "buses"?: Array<string>;
      "graphics"?: Array<string>;
      "hierarchical_labels"?: Array<string>;
      "net_labels"?: Array<string>;
      "no_connects"?: Array<({
        "junction"?: never;
        "part": string;
        "terminal": string;
      } | {
        "junction": string;
        "part"?: never;
        "terminal"?: never;
      })>;
      "sheet_pins"?: Array<string>;
      "sheets"?: Array<string>;
      "symbols": Array<string>;
      "texts"?: Array<string>;
      "wires": Array<string>;
    };
    "sheet"?: string;
  }): unknown;
  "schematic.complete_packages"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "scope"?: ("none" | "sheet" | "project");
    "sheet"?: string;
  }): unknown;
  "schematic.connect_pins"(options: {
    "expected_revision": number;
    "from": {
      "symbol": string;
      "terminal": string;
    };
    "sheet"?: string;
    "to": {
      "symbol": string;
      "terminal": string;
    };
  }): unknown;
  "schematic.copy"(options: {
    "expected_revision": number;
    "items": {
      "bus_entries"?: Array<string>;
      "buses"?: Array<string>;
      "graphics"?: Array<string>;
      "hierarchical_labels"?: Array<string>;
      "net_labels"?: Array<string>;
      "no_connects"?: Array<({
        "junction"?: never;
        "part": string;
        "terminal": string;
      } | {
        "junction": string;
        "part"?: never;
        "terminal"?: never;
      })>;
      "sheet_pins"?: Array<string>;
      "sheets"?: Array<string>;
      "symbols": Array<string>;
      "texts"?: Array<string>;
      "wires": Array<string>;
    };
    "objects"?: Array<string>;
    "sheet"?: string;
  }): unknown;
  "schematic.create_sheet"(options: {
    "expected_revision": number;
    "name": string;
    "sheet"?: string;
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "schematic.cut"(options: {
    "expected_revision": number;
    "items": {
      "bus_entries"?: Array<string>;
      "buses"?: Array<string>;
      "graphics"?: Array<string>;
      "hierarchical_labels"?: Array<string>;
      "net_labels"?: Array<string>;
      "no_connects"?: Array<({
        "junction"?: never;
        "part": string;
        "terminal": string;
      } | {
        "junction": string;
        "part"?: never;
        "terminal"?: never;
      })>;
      "sheet_pins"?: Array<string>;
      "sheets"?: Array<string>;
      "symbols": Array<string>;
      "texts"?: Array<string>;
      "wires": Array<string>;
    };
    "objects"?: Array<string>;
    "sheet"?: string;
  }): unknown;
  "schematic.delete_bus"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "id": string;
    "sheet"?: string;
  }): unknown;
  "schematic.delete_bus_entry"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "id": string;
    "sheet"?: string;
  }): unknown;
  "schematic.delete_graphic"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "id": string;
    "sheet"?: string;
  }): unknown;
  "schematic.delete_hierarchical_label"(options: {
    "expected_revision": number;
    "id": string;
    "sheet"?: string;
  }): unknown;
  "schematic.delete_items"(options: {
    "expected_revision": number;
    "items": {
      "bus_entries"?: Array<string>;
      "buses"?: Array<string>;
      "graphics"?: Array<string>;
      "hierarchical_labels"?: Array<string>;
      "net_labels"?: Array<string>;
      "no_connects"?: Array<({
        "junction"?: never;
        "part": string;
        "terminal": string;
      } | {
        "junction": string;
        "part"?: never;
        "terminal"?: never;
      })>;
      "sheet_pins"?: Array<string>;
      "sheets"?: Array<string>;
      "symbols": Array<string>;
      "texts"?: Array<string>;
      "wires": Array<string>;
    };
    "keep_wires"?: boolean;
    "sheet"?: string;
  }): unknown;
  "schematic.delete_net_label"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "id": string;
    "sheet"?: string;
  }): unknown;
  "schematic.delete_symbol"(options: {
    "expected_revision": number;
    "keep_wires"?: boolean;
    "sheet"?: string;
    "symbol": string;
  }): unknown;
  "schematic.delete_text"(options: {
    "expected_revision": number;
    "id": string;
    "sheet"?: string;
  }): unknown;
  "schematic.delete_wire"(options: {
    "expected_revision": number;
    "sheet"?: string;
    "wire": string;
  }): unknown;
  "schematic.delete_wire_segment"(options: {
    "at": {
      "x_nm": number;
      "y_nm": number;
    };
    "expected_revision": number;
    "sheet"?: string;
    "wire": string;
  }): unknown;
  "schematic.detach_junction_branch"(options: {
    "expected_revision": (number | string);
    "junction": string;
    "sheet"?: string;
    "wire": string;
  }): unknown;
  "schematic.distribute_symbols"(options: {
    "allow_connectivity_change"?: boolean;
    "anchor"?: ("min" | "max" | "center");
    "auto_heal"?: boolean;
    "axis": ("x" | "y");
    "dry_run"?: boolean;
    "expected_revision": number;
    "grid_nm"?: number;
    "pitch_nm"?: number;
    "sheet"?: string;
    "span_nm"?: number;
    "symbols": Array<string>;
  }): unknown;
  "schematic.draw_bus"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "points": Array<{
      "x_nm": number;
      "y_nm": number;
    }>;
    "sheet"?: string;
  }): unknown;
  "schematic.draw_wire"(options: {
    "auto_heal"?: boolean;
    "bends": Array<{
      "x_nm": number;
      "y_nm": number;
    }>;
    "expected_revision": number;
    "from": ({
      "at"?: never;
      "junction"?: never;
      "label"?: never;
      "net_label"?: never;
      "sheet_pin"?: never;
      "symbol": string;
      "terminal": string;
      "wire"?: never;
      "x_nm"?: never;
      "y_nm"?: never;
    } | {
      "at"?: never;
      "junction": string;
      "label"?: never;
      "net_label"?: never;
      "sheet_pin"?: never;
      "symbol"?: never;
      "terminal"?: never;
      "wire"?: never;
      "x_nm"?: never;
      "y_nm"?: never;
    } | {
      "at"?: never;
      "junction"?: never;
      "label"?: never;
      "net_label"?: never;
      "sheet_pin"?: never;
      "symbol"?: never;
      "terminal"?: never;
      "wire"?: never;
      "x_nm": number;
      "y_nm": number;
    } | {
      "at": {
        "x_nm": number;
        "y_nm": number;
      };
      "junction"?: never;
      "label"?: never;
      "net_label"?: never;
      "sheet_pin"?: never;
      "symbol"?: never;
      "terminal"?: never;
      "wire": string;
      "x_nm"?: never;
      "y_nm"?: never;
    } | {
      "at"?: never;
      "junction"?: never;
      "label": string;
      "net_label"?: never;
      "sheet_pin"?: never;
      "symbol"?: never;
      "terminal"?: never;
      "wire"?: never;
      "x_nm"?: never;
      "y_nm"?: never;
    } | {
      "at"?: never;
      "junction"?: never;
      "label"?: never;
      "net_label"?: never;
      "sheet_pin": string;
      "symbol"?: never;
      "terminal"?: never;
      "wire"?: never;
      "x_nm"?: never;
      "y_nm"?: never;
    } | {
      "at"?: never;
      "junction"?: never;
      "label"?: never;
      "net_label": string;
      "sheet_pin"?: never;
      "symbol"?: never;
      "terminal"?: never;
      "wire"?: never;
      "x_nm"?: never;
      "y_nm"?: never;
    });
    "sheet"?: string;
    "to": ({
      "at"?: never;
      "junction"?: never;
      "label"?: never;
      "net_label"?: never;
      "sheet_pin"?: never;
      "symbol": string;
      "terminal": string;
      "wire"?: never;
      "x_nm"?: never;
      "y_nm"?: never;
    } | {
      "at"?: never;
      "junction": string;
      "label"?: never;
      "net_label"?: never;
      "sheet_pin"?: never;
      "symbol"?: never;
      "terminal"?: never;
      "wire"?: never;
      "x_nm"?: never;
      "y_nm"?: never;
    } | {
      "at"?: never;
      "junction"?: never;
      "label"?: never;
      "net_label"?: never;
      "sheet_pin"?: never;
      "symbol"?: never;
      "terminal"?: never;
      "wire"?: never;
      "x_nm": number;
      "y_nm": number;
    } | {
      "at": {
        "x_nm": number;
        "y_nm": number;
      };
      "junction"?: never;
      "label"?: never;
      "net_label"?: never;
      "sheet_pin"?: never;
      "symbol"?: never;
      "terminal"?: never;
      "wire": string;
      "x_nm"?: never;
      "y_nm"?: never;
    } | {
      "at"?: never;
      "junction"?: never;
      "label": string;
      "net_label"?: never;
      "sheet_pin"?: never;
      "symbol"?: never;
      "terminal"?: never;
      "wire"?: never;
      "x_nm"?: never;
      "y_nm"?: never;
    } | {
      "at"?: never;
      "junction"?: never;
      "label"?: never;
      "net_label"?: never;
      "sheet_pin": string;
      "symbol"?: never;
      "terminal"?: never;
      "wire"?: never;
      "x_nm"?: never;
      "y_nm"?: never;
    } | {
      "at"?: never;
      "junction"?: never;
      "label"?: never;
      "net_label": string;
      "sheet_pin"?: never;
      "symbol"?: never;
      "terminal"?: never;
      "wire"?: never;
      "x_nm"?: never;
      "y_nm"?: never;
    });
  }): unknown;
  "schematic.edit_hierarchical_label"(options: {
    "auto_heal"?: boolean;
    "direction": ("input" | "output" | "bidirectional" | "tri_state" | "passive");
    "expected_revision": number;
    "id": string;
    "name": string;
    "orientation"?: ("right" | "down" | "left" | "up");
    "sheet"?: string;
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "schematic.erc_report"(options: Record<string, never>): unknown;
  "schematic.export_easyeda_pro"(options: {
    "sheet"?: string;
  }): unknown;
  "schematic.export_pdf"(options: {
    "sheet"?: string;
    "style"?: ("monochrome" | "color");
    "variant"?: (null | string);
  }): unknown;
  "schematic.heal_wires"(options: {
    "expected_revision": number;
    "items": {
      "bus_entries"?: Array<string>;
      "buses"?: Array<string>;
      "graphics"?: Array<string>;
      "hierarchical_labels"?: Array<string>;
      "net_labels"?: Array<string>;
      "no_connects"?: Array<({
        "junction"?: never;
        "part": string;
        "terminal": string;
      } | {
        "junction": string;
        "part"?: never;
        "terminal"?: never;
      })>;
      "sheet_pins"?: Array<string>;
      "sheets"?: Array<string>;
      "symbols": Array<string>;
      "texts"?: Array<string>;
      "wires": Array<string>;
    };
    "sheet"?: string;
  }): unknown;
  "schematic.insert_block"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "sheet"?: string;
    "text": string;
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "schematic.inspect_bus_members"(options: {
    "id": string;
    "sheet"?: string;
  }): unknown;
  "schematic.inspect_buses"(options: {
    "sheet"?: string;
  }): unknown;
  "schematic.inspect_junction"(options: {
    "expected_revision"?: (number | string);
    "junction": string;
    "sheet"?: string;
    "wire"?: string;
  }): unknown;
  "schematic.inspect_rating_rules"(options: Record<string, never>): unknown;
  "schematic.inspect_sheet"(options: {
    "bounds"?: {
      "max": {
        "x_nm": number;
        "y_nm": number;
      };
      "min": {
        "x_nm": number;
        "y_nm": number;
      };
    };
    "expected_revision"?: number;
    "kinds"?: Array<("symbols" | "wires" | "junctions" | "net_labels" | "hierarchical_labels" | "sheet_symbols" | "buses" | "bus_entries" | "texts" | "graphics")>;
    "limit"?: number;
    "max_bytes"?: number;
    "offset"?: number;
    "sheet"?: string;
  }): unknown;
  "schematic.join_wires"(options: {
    "at"?: {
      "x_nm": number;
      "y_nm": number;
    };
    "dry_run"?: boolean;
    "expected_revision": number;
    "other": string;
    "sheet"?: string;
    "wire": string;
  }): unknown;
  "schematic.label_pins"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "length_nm"?: number;
    "pins"?: Array<{
      "name"?: string;
      "pin": string;
    }>;
    "prefix"?: string;
    "sheet"?: string;
    "style": ("local" | "global" | "hierarchical");
    "suffix"?: string;
    "symbol": string;
  }): unknown;
  "schematic.merge_sheet"(options: {
    "expected_revision": number;
    "sheet": string;
  }): unknown;
  "schematic.mirror_items"(options: {
    "axis": ("horizontal" | "vertical");
    "connect_pins"?: boolean;
    "dry_run"?: boolean;
    "expected_revision": number;
    "items": {
      "bus_entries"?: Array<string>;
      "buses"?: Array<string>;
      "graphics"?: Array<string>;
      "hierarchical_labels"?: Array<string>;
      "net_labels"?: Array<string>;
      "no_connects"?: Array<({
        "junction"?: never;
        "part": string;
        "terminal": string;
      } | {
        "junction": string;
        "part"?: never;
        "terminal"?: never;
      })>;
      "sheet_pins"?: Array<string>;
      "sheets"?: Array<string>;
      "symbols"?: Array<string>;
      "texts"?: Array<string>;
      "wires"?: Array<string>;
    };
    "join_nets"?: boolean;
    "sheet"?: string;
  }): unknown;
  "schematic.mirror_symbol"(options: {
    "axis": ("horizontal" | "vertical");
    "connect_pins"?: boolean;
    "dry_run"?: boolean;
    "expected_revision": number;
    "join_nets"?: boolean;
    "sheet"?: string;
    "symbol": string;
  }): unknown;
  "schematic.move_items"(options: {
    "auto_heal"?: boolean;
    "connect_pins"?: boolean;
    "disconnect"?: boolean;
    "dry_run"?: boolean;
    "dx_nm": number;
    "dy_nm": number;
    "expected_revision": number;
    "items": {
      "bus_entries"?: Array<string>;
      "buses"?: Array<string>;
      "graphics"?: Array<string>;
      "hierarchical_labels"?: Array<string>;
      "net_labels"?: Array<string>;
      "no_connects"?: Array<({
        "junction"?: never;
        "part": string;
        "terminal": string;
      } | {
        "junction": string;
        "part"?: never;
        "terminal"?: never;
      })>;
      "sheet_pins"?: Array<string>;
      "sheets"?: Array<string>;
      "symbols"?: Array<string>;
      "texts"?: Array<string>;
      "wires"?: Array<string>;
    };
    "join_nets"?: boolean;
    "sheet"?: string;
  }): unknown;
  "schematic.move_junction"(options: {
    "auto_heal"?: boolean;
    "expected_revision": number;
    "junction": string;
    "sheet"?: string;
    "to": {
      "x_nm": number;
      "y_nm": number;
    };
  }): unknown;
  "schematic.move_sheet"(options: {
    "expected_revision": number;
    "id": string;
    "join_nets"?: boolean;
    "sheet"?: string;
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "schematic.move_sheet_pin"(options: {
    "expected_revision": number;
    "id": string;
    "join_nets"?: boolean;
    "pin": string;
    "sheet"?: string;
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "schematic.move_symbol"(options: {
    "auto_heal"?: boolean;
    "connect_pins"?: boolean;
    "disconnect"?: boolean;
    "dry_run"?: boolean;
    "expected_revision": number;
    "join_nets"?: boolean;
    "rotation"?: (0 | 90 | 180 | 270);
    "sheet"?: string;
    "symbol": string;
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "schematic.move_wire_corner"(options: {
    "at": {
      "x_nm": number;
      "y_nm": number;
    };
    "auto_heal"?: boolean;
    "expected_revision": number;
    "sheet"?: string;
    "to": {
      "x_nm": number;
      "y_nm": number;
    };
    "wire": string;
  }): unknown;
  "schematic.move_wire_segment"(options: {
    "at": {
      "x_nm": number;
      "y_nm": number;
    };
    "auto_heal"?: boolean;
    "connect_ends"?: Array<string>;
    "expected_revision": number;
    "sheet"?: string;
    "to": {
      "x_nm": number;
      "y_nm": number;
    };
    "wire": string;
  }): unknown;
  "schematic.paste"(options: {
    "connect_pins"?: boolean;
    "expected_revision": number;
    "join_nets"?: boolean;
    "net_name_suffix"?: string;
    "references"?: ("renumber" | "preserve");
    "reuse_sheets"?: boolean;
    "rotation"?: (0 | 90 | 180 | 270);
    "sheet"?: string;
    "text": string;
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "schematic.place_bus_entry"(options: {
    "direction": ("up_right" | "down_right" | "down_left" | "up_left");
    "dry_run"?: boolean;
    "expected_revision": number;
    "sheet"?: string;
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "schematic.place_fields"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "include_moved"?: boolean;
    "sheet"?: string;
    "symbols"?: Array<string>;
  }): unknown;
  "schematic.place_graphic"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "shape": ({
      "end"?: never;
      "kind": "line";
      "points": Array<{
        "x_nm": number;
        "y_nm": number;
      }>;
      "start"?: never;
    } | {
      "end": {
        "x_nm": number;
        "y_nm": number;
      };
      "kind": "rectangle";
      "points"?: never;
      "start": {
        "x_nm": number;
        "y_nm": number;
      };
    });
    "sheet"?: string;
    "stroke_width_nm"?: number;
    "style"?: ("solid" | "dashed" | "dotted");
  }): unknown;
  "schematic.place_net_label"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "name": string;
    "rotation"?: (0 | 90 | 180 | 270);
    "shape"?: ("input" | "output" | "bidirectional" | "tri_state" | "passive" | null);
    "sheet"?: string;
    "style": ("local" | "global" | "bus");
    "text"?: {
      "align": ("start" | "middle" | "end");
      "height_nm": number;
      "offset": (null | {
        "x_nm": number;
        "y_nm": number;
      });
      "rotation": (0 | 90 | 180 | 270);
      "show_name": boolean;
      "visible": boolean;
    };
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "schematic.place_part"(options: {
    "auto_heal"?: boolean;
    "columns"?: number;
    "connect_pins"?: boolean;
    "definition": string;
    "definition_digest": string;
    "definition_revision": number;
    "expected_revision": number;
    "join_nets"?: boolean;
    "library": string;
    "manufacturer"?: (null | {
      "id": string;
      "library": string;
      "revision": number;
    });
    "manufacturer_digest"?: string;
    "package"?: (string | null);
    "requirements"?: Record<string, ({
      "maximum"?: never;
      "minimum"?: never;
      "operator": ("exact" | "at_least" | "at_most");
      "value": {
        "type": ("quantity" | "integer" | "choice" | "text" | "boolean");
        "unit"?: string;
        "value": unknown;
      };
      "values"?: never;
    } | {
      "maximum": {
        "type": ("quantity" | "integer" | "choice" | "text" | "boolean");
        "unit"?: string;
        "value": unknown;
      };
      "minimum": {
        "type": ("quantity" | "integer" | "choice" | "text" | "boolean");
        "unit"?: string;
        "value": unknown;
      };
      "operator": "range";
      "value"?: never;
      "values"?: never;
    } | {
      "maximum"?: never;
      "minimum"?: never;
      "operator": "one_of";
      "value"?: never;
      "values": Array<{
        "type": ("quantity" | "integer" | "choice" | "text" | "boolean");
        "unit"?: string;
        "value": unknown;
      }>;
    })>;
    "rotation"?: (0 | 90 | 180 | 270);
    "sheet"?: string;
    "spacing_nm"?: number;
    "unit"?: string;
    "units"?: ("all" | Array<string>);
    "value"?: string;
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "schematic.place_resistor"(options: {
    "auto_heal"?: boolean;
    "connect_pins"?: boolean;
    "expected_revision": number;
    "join_nets"?: boolean;
    "sheet"?: string;
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "schematic.place_sheet"(options: {
    "child": string;
    "expected_revision": number;
    "sheet"?: string;
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "schematic.place_symbol"(options: {
    "auto_heal"?: boolean;
    "connect_pins"?: boolean;
    "definition": string;
    "definition_digest"?: string;
    "definition_revision"?: number;
    "expected_revision": number;
    "join_nets"?: boolean;
    "library"?: string;
    "rotation"?: (0 | 90 | 180 | 270);
    "sheet"?: string;
    "unit"?: string;
    "value"?: string;
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "schematic.place_text"(options: {
    "align"?: ("start" | "middle" | "end");
    "expected_revision": number;
    "height_nm"?: number;
    "rotation"?: (0 | 90 | 180 | 270);
    "sheet"?: string;
    "text": string;
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "schematic.place_unit"(options: {
    "auto_heal"?: boolean;
    "component": string;
    "connect_pins"?: boolean;
    "expected_revision": number;
    "join_nets"?: boolean;
    "rotation"?: (0 | 90 | 180 | 270);
    "sheet"?: string;
    "unit": string;
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "schematic.power_tree"(options: Record<string, never>): unknown;
  "schematic.prepare_text_paste"(options: {
    "expected_revision": number;
    "net_name_suffix"?: string;
    "spacing_nm": number;
    "style": ("local" | "global");
    "text": string;
  }): unknown;
  "schematic.preview_merge_sheet"(options: {
    "expected_revision"?: number;
    "sheet": string;
  }): unknown;
  "schematic.preview_split_sheet"(options: {
    "expected_revision"?: number;
    "items": {
      "bus_entries"?: Array<string>;
      "buses"?: Array<string>;
      "graphics"?: Array<string>;
      "hierarchical_labels"?: Array<string>;
      "net_labels"?: Array<string>;
      "no_connects"?: Array<({
        "junction"?: never;
        "part": string;
        "terminal": string;
      } | {
        "junction": string;
        "part"?: never;
        "terminal"?: never;
      })>;
      "sheet_pins"?: Array<string>;
      "sheets"?: Array<string>;
      "symbols": Array<string>;
      "texts"?: Array<string>;
      "wires": Array<string>;
    };
    "name": string;
    "sheet"?: string;
  }): unknown;
  "schematic.preview_wire_cleanup"(options: {
    "expected_revision"?: number;
    "items": {
      "bus_entries"?: Array<string>;
      "buses"?: Array<string>;
      "graphics"?: Array<string>;
      "hierarchical_labels"?: Array<string>;
      "net_labels"?: Array<string>;
      "no_connects"?: Array<({
        "junction"?: never;
        "part": string;
        "terminal": string;
      } | {
        "junction": string;
        "part"?: never;
        "terminal"?: never;
      })>;
      "sheet_pins"?: Array<string>;
      "sheets"?: Array<string>;
      "symbols": Array<string>;
      "texts"?: Array<string>;
      "wires": Array<string>;
    };
    "sheet"?: string;
  }): unknown;
  "schematic.remove_erc_waiver"(options: {
    "expected_revision": number;
    "finding": {
      "key": string;
      "sheet"?: string;
    };
  }): unknown;
  "schematic.remove_sheet"(options: {
    "expected_revision": number;
    "id": string;
    "sheet"?: string;
  }): unknown;
  "schematic.replace_text"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "find": string;
    "items"?: Array<{
      "field"?: string;
      "id": string;
    }>;
    "kinds"?: Array<("net_labels" | "hierarchical_labels" | "notes" | "fields")>;
    "match_case"?: boolean;
    "replace": string;
    "sheet"?: string;
    "whole"?: boolean;
  }): unknown;
  "schematic.resize_sheet"(options: {
    "expected_revision": number;
    "height_nm": number;
    "id": string;
    "join_nets"?: boolean;
    "sheet"?: string;
    "width_nm": number;
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "schematic.rotate_items"(options: {
    "clockwise"?: boolean;
    "connect_pins"?: boolean;
    "dry_run"?: boolean;
    "expected_revision": number;
    "items": {
      "bus_entries"?: Array<string>;
      "buses"?: Array<string>;
      "graphics"?: Array<string>;
      "hierarchical_labels"?: Array<string>;
      "net_labels"?: Array<string>;
      "no_connects"?: Array<({
        "junction"?: never;
        "part": string;
        "terminal": string;
      } | {
        "junction": string;
        "part"?: never;
        "terminal"?: never;
      })>;
      "sheet_pins"?: Array<string>;
      "sheets"?: Array<string>;
      "symbols"?: Array<string>;
      "texts"?: Array<string>;
      "wires"?: Array<string>;
    };
    "join_nets"?: boolean;
    "sheet"?: string;
  }): unknown;
  "schematic.rotate_symbol"(options: {
    "clockwise"?: boolean;
    "connect_pins"?: boolean;
    "dry_run"?: boolean;
    "expected_revision": number;
    "join_nets"?: boolean;
    "sheet"?: string;
    "symbol": string;
  }): unknown;
  "schematic.route_wire"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "from": {
      "symbol": string;
      "terminal": string;
    };
    "sheet"?: string;
    "to": {
      "symbol": string;
      "terminal": string;
    };
  }): unknown;
  "schematic.run_erc"(options: {
    "severities"?: {
      "lone_global_label"?: ("ignore" | "warning" | "error");
    };
    "strict"?: boolean;
  }): unknown;
  "schematic.set_bus"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "id": string;
    "points": Array<{
      "x_nm": number;
      "y_nm": number;
    }>;
    "sheet"?: string;
  }): unknown;
  "schematic.set_bus_entry"(options: {
    "direction"?: ("up_right" | "down_right" | "down_left" | "up_left");
    "dry_run"?: boolean;
    "expected_revision": number;
    "id": string;
    "sheet"?: string;
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "schematic.set_directives"(options: {
    "directives": Array<{
      "entries": Array<({
        "class"?: never;
        "gap_nm"?: never;
        "kind": "rule";
        "name"?: never;
        "negative"?: never;
        "net"?: never;
        "priority": number;
        "property": ("clearance_nm" | "min_track_width_nm" | "edge_clearance_nm" | "min_annular_ring_nm" | "min_via_diameter_nm" | "max_via_diameter_nm" | "min_via_drill_nm" | "max_via_drill_nm" | "preferred_track_width_nm" | "preferred_via_diameter_nm" | "preferred_via_drill_nm");
        "value_nm": number;
      } | {
        "class": string;
        "gap_nm"?: never;
        "kind": "class";
        "name"?: never;
        "negative"?: never;
        "net"?: never;
        "priority"?: never;
        "property"?: never;
        "value_nm"?: never;
      } | {
        "class"?: never;
        "gap_nm": number;
        "kind": "pair";
        "name": string;
        "negative": string;
        "net"?: never;
        "priority"?: never;
        "property"?: never;
        "value_nm"?: never;
      } | {
        "class"?: never;
        "gap_nm"?: never;
        "kind": "reference";
        "name"?: never;
        "negative"?: never;
        "net": string;
        "priority"?: never;
        "property"?: never;
        "value_nm"?: never;
      })>;
      "id": string;
      "net": string;
      "topology_changed"?: boolean;
    }>;
    "expected_revision": number;
    "project": string;
  }): unknown;
  "schematic.set_graphic"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "id": string;
    "shape"?: ({
      "end"?: never;
      "kind": "line";
      "points": Array<{
        "x_nm": number;
        "y_nm": number;
      }>;
      "start"?: never;
    } | {
      "end": {
        "x_nm": number;
        "y_nm": number;
      };
      "kind": "rectangle";
      "points"?: never;
      "start": {
        "x_nm": number;
        "y_nm": number;
      };
    });
    "sheet"?: string;
    "stroke_width_nm"?: number;
    "style"?: ("solid" | "dashed" | "dotted");
  }): unknown;
  "schematic.set_net_label"(options: {
    "auto_heal"?: boolean;
    "dry_run"?: boolean;
    "expected_revision": number;
    "id": string;
    "keep_connected"?: boolean;
    "name": string;
    "rotation"?: (0 | 90 | 180 | 270);
    "shape"?: ("input" | "output" | "bidirectional" | "tri_state" | "passive" | null);
    "sheet"?: string;
    "style": ("local" | "global" | "bus");
    "text"?: {
      "align": ("start" | "middle" | "end");
      "height_nm": number;
      "offset": (null | {
        "x_nm": number;
        "y_nm": number;
      });
      "rotation": (0 | 90 | 180 | 270);
      "show_name": boolean;
      "visible": boolean;
    };
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "schematic.set_no_connect"(options: ({
    "expected_revision": number;
    "marked": boolean;
    "target"?: ({
      "junction"?: never;
      "part": string;
      "terminal": string;
    } | {
      "junction": string;
      "part"?: never;
      "terminal"?: never;
    });
    "targets"?: Array<({
      "junction"?: never;
      "part": string;
      "terminal": string;
    } | {
      "junction": string;
      "part"?: never;
      "terminal"?: never;
    })>;
  } & ({
    "target": ({
      "junction"?: never;
      "part": string;
      "terminal": string;
    } | {
      "junction": string;
      "part"?: never;
      "terminal"?: never;
    });
    "targets"?: never;
  } | {
    "target"?: never;
    "targets": Array<({
      "junction"?: never;
      "part": string;
      "terminal": string;
    } | {
      "junction": string;
      "part"?: never;
      "terminal"?: never;
    })>;
  }))): unknown;
  "schematic.set_rating_rules"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "rules": Array<{
      "category": {
        "id": string;
        "library": string;
      };
      "field": string;
      "percent": number;
    }>;
  }): unknown;
  "schematic.set_symbol_fields"(options: {
    "auto_heal"?: boolean;
    "connect_pins"?: boolean;
    "designator_locked"?: boolean;
    "dry_run"?: boolean;
    "expected_revision": number;
    "field_layout"?: Record<string, {
      "align": ("start" | "middle" | "end");
      "height_nm": number;
      "offset": (null | {
        "x_nm": number;
        "y_nm": number;
      });
      "rotation": (0 | 90 | 180 | 270);
      "show_name": boolean;
      "visible": boolean;
    }>;
    "join_nets"?: boolean;
    "metadata"?: {
      "attributes": {
        "do_not_populate": boolean;
        "exclude_from_board": boolean;
        "exclude_from_bom": boolean;
        "exclude_from_position_files": boolean;
        "exclude_from_simulation": boolean;
      };
      "fields": Record<string, {
        "name": string;
        "value": string;
      }>;
    };
    "reference"?: string;
    "rotation"?: (0 | 90 | 180 | 270);
    "sheet"?: string;
    "simulation_source"?: (null | {
      "ac": number;
      "dc": number;
      "phase_deg": number;
      "wave": ("Constant" | {
        "Pulse": {
          "delay": number;
          "fall": number;
          "high": number;
          "low": number;
          "period": number;
          "rise": number;
          "width": number;
        };
        "Sine"?: never;
      } | {
        "Pulse"?: never;
        "Sine": {
          "amplitude": number;
          "damping": number;
          "delay": number;
          "hz": number;
          "offset": number;
          "phase_deg": number;
        };
      });
    });
    "symbol": string;
    "value"?: string;
    "x_nm"?: number;
    "y_nm"?: number;
  }): unknown;
  "schematic.set_text"(options: {
    "align"?: ("start" | "middle" | "end");
    "expected_revision": number;
    "height_nm"?: number;
    "id": string;
    "rotation"?: (0 | 90 | 180 | 270);
    "sheet"?: string;
    "text": string;
    "x_nm": number;
    "y_nm": number;
  }): unknown;
  "schematic.set_wires_locked"(options: {
    "expected_revision": number;
    "items": {
      "bus_entries"?: Array<string>;
      "buses"?: Array<string>;
      "graphics"?: Array<string>;
      "hierarchical_labels"?: Array<string>;
      "net_labels"?: Array<string>;
      "no_connects"?: Array<({
        "junction"?: never;
        "part": string;
        "terminal": string;
      } | {
        "junction": string;
        "part"?: never;
        "terminal"?: never;
      })>;
      "sheet_pins"?: Array<string>;
      "sheets"?: Array<string>;
      "symbols": Array<string>;
      "texts"?: Array<string>;
      "wires": Array<string>;
    };
    "locked": boolean;
    "sheet"?: string;
  }): unknown;
  "schematic.slice_wire"(options: {
    "at": {
      "x_nm": number;
      "y_nm": number;
    };
    "expected_revision": number;
    "sheet"?: string;
    "wire": string;
  }): unknown;
  "schematic.split_sheet"(options: {
    "expected_revision": number;
    "items": {
      "bus_entries"?: Array<string>;
      "buses"?: Array<string>;
      "graphics"?: Array<string>;
      "hierarchical_labels"?: Array<string>;
      "net_labels"?: Array<string>;
      "no_connects"?: Array<({
        "junction"?: never;
        "part": string;
        "terminal": string;
      } | {
        "junction": string;
        "part"?: never;
        "terminal"?: never;
      })>;
      "sheet_pins"?: Array<string>;
      "sheets"?: Array<string>;
      "symbols": Array<string>;
      "texts"?: Array<string>;
      "wires": Array<string>;
    };
    "name": string;
    "sheet"?: string;
    "x_nm"?: number;
    "y_nm"?: number;
  }): unknown;
  "schematic.swap_units"(options: {
    "dry_run"?: boolean;
    "expected_revision": number;
    "symbol": string;
    "with": string;
  }): unknown;
  "schematic.waive_erc_finding"(options: {
    "expected_revision": number;
    "finding": {
      "key": string;
      "sheet"?: string;
    };
    "reason": string;
  }): unknown;
  "sheet.create"(options: {
    "expected_revision": number;
    "name": string;
  }): unknown;
  "sheet.delete"(options: {
    "expected_revision": number;
    "sheet": string;
  }): unknown;
  "sheet.rename"(options: {
    "expected_revision": number;
    "name": string;
    "sheet": string;
  }): unknown;
  "sheet.set_page"(options: {
    "at"?: {
      "x_nm": number;
      "y_nm": number;
    };
    "expected_revision": number;
    "orientation": ("landscape" | "portrait");
    "paper": ("a4" | "a3" | "a2" | "a1" | "a0");
    "sheet": string;
  }): unknown;
  "sheet.set_template"(options: {
    "expected_revision": number;
    "sheet": string;
    "template": (null | {
      "library": string;
      "name": string;
      "revision": number;
    });
  }): unknown;
  "simulation.set_setup"(options: {
    "configuration": {
      "playback_speed"?: number;
      "probes"?: Array<object>;
      "setup"?: object;
    };
    "expected_revision": number;
    "sheet": string;
  }): unknown;
  "template.list"(options: Record<string, never>): unknown;
  /** Window command. */
  "ui.at"(options: {
    "handle": string;
    "window": number;
  }): unknown;
  /** Window command. */
  "ui.cancel"(options: Record<string, never>): unknown;
  /** Window command. */
  "ui.click"(options: {
    "button"?: ("left" | "right" | "middle");
    "layout"?: number;
    "modifiers"?: {
      "alt"?: boolean;
      "command"?: boolean;
      "ctrl"?: boolean;
      "shift"?: boolean;
    };
    "target": ({
      "handle": string;
      "x"?: never;
      "y"?: never;
    } | {
      "handle"?: never;
      "x": number;
      "y": number;
    });
    "window": number;
  }): unknown;
  /** Window command. */
  "ui.drag"(options: {
    "button"?: ("left" | "right" | "middle");
    "from": ({
      "handle": string;
      "x"?: never;
      "y"?: never;
    } | {
      "handle"?: never;
      "x": number;
      "y": number;
    });
    "layout"?: number;
    "modifiers"?: {
      "alt"?: boolean;
      "command"?: boolean;
      "ctrl"?: boolean;
      "shift"?: boolean;
    };
    "steps": number;
    "to": ({
      "handle": string;
      "x"?: never;
      "y"?: never;
    } | {
      "handle"?: never;
      "x": number;
      "y": number;
    });
    "window": number;
  }): unknown;
  /** Window command. */
  "ui.handles"(options: {
    "prefix"?: string;
    "window": number;
  }): unknown;
  /** Window command. */
  "ui.inspect"(options: Record<string, never>): unknown;
  /** Window command. */
  "ui.key"(options: {
    "key": string;
    "layout"?: number;
    "modifiers"?: {
      "alt"?: boolean;
      "command"?: boolean;
      "ctrl"?: boolean;
      "shift"?: boolean;
    };
    "window": number;
  }): unknown;
  /** Window command. */
  "ui.move"(options: {
    "layout"?: number;
    "target": ({
      "handle": string;
      "x"?: never;
      "y"?: never;
    } | {
      "handle"?: never;
      "x": number;
      "y": number;
    });
    "window": number;
  }): unknown;
  /** Window command. */
  "ui.project"(options: {
    "at": {
      "x_nm": number;
      "y_nm": number;
    };
    "view": number;
  }): unknown;
  /** Window command. */
  "ui.resize"(options: {
    "height": number;
    "width": number;
    "window": number;
  }): unknown;
  /** Window command. */
  "ui.screenshot"(options: {
    "max_side"?: number;
    "view"?: number;
    "window": number;
  }): unknown;
  /** Window command. */
  "ui.scroll"(options: {
    "delta_x": number;
    "delta_y": number;
    "layout"?: number;
    "modifiers"?: {
      "alt"?: boolean;
      "command"?: boolean;
      "ctrl"?: boolean;
      "shift"?: boolean;
    };
    "target": ({
      "handle": string;
      "x"?: never;
      "y"?: never;
    } | {
      "handle"?: never;
      "x": number;
      "y": number;
    });
    "window": number;
  }): unknown;
  /** Window command. */
  "ui.text"(options: {
    "layout"?: number;
    "text": string;
    "window": number;
  }): unknown;
  /** Window command. */
  "ui.window"(options: {
    "window": number;
  }): unknown;
  /** Window command. */
  "view.apply_preset"(options: {
    "preset": string;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.center"(options: {
    "at": {
      "x_nm": number;
      "y_nm": number;
    };
    "view": number;
  }): unknown;
  /** Window command. */
  "view.close"(options: {
    "view": number;
  }): unknown;
  /** Window command. */
  "view.delete_preset"(options: {
    "preset": string;
  }): unknown;
  /** Window command. */
  "view.detach"(options: {
    "view": number;
  }): unknown;
  /** Window command. */
  "view.dock"(options: {
    "beside"?: number;
    "scope"?: ("pane" | "window");
    "side"?: ("left" | "right" | "top" | "bottom");
    "view": number;
  }): unknown;
  /** Window command. */
  "view.fit"(options: {
    "view": number;
  }): unknown;
  /** Window command. */
  "view.focus"(options: {
    "view": number;
  }): unknown;
  /** Window command. */
  "view.go_to_part_or_pin"(options: {
    "query": string;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.highlight_net"(options: {
    "expected_revision": number;
    "history_root_revision": number;
    "target": ({
      "footprint"?: never;
      "id"?: never;
      "index"?: never;
      "kind": "wire";
      "pad"?: never;
      "wire": string;
    } | {
      "footprint"?: never;
      "id"?: never;
      "index": number;
      "kind": "net";
      "pad"?: never;
      "wire"?: never;
    } | {
      "footprint": string;
      "id"?: never;
      "index"?: never;
      "kind": "pad";
      "pad": string;
      "wire"?: never;
    } | {
      "footprint"?: never;
      "id": string;
      "index"?: never;
      "kind": "copper";
      "pad"?: never;
      "wire"?: never;
    } | {
      "footprint"?: never;
      "id"?: never;
      "index"?: never;
      "kind": "clear";
      "pad"?: never;
      "wire"?: never;
    });
    "view": number;
  }): unknown;
  /** Window command. */
  "view.locate_track"(options: {
    "board": string;
    "expected_revision": number;
    "history_root_revision": number;
    "track": string;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.navigate_layer"(options: {
    "direction": ("next" | "previous" | "front" | "back");
    "view": number;
  }): unknown;
  /** Window command. */
  "view.open_beside"(options: {
    "beside"?: number;
    "side"?: ("left" | "right" | "top" | "bottom");
    "view": number;
  }): unknown;
  /** Window command. */
  "view.open_sheet"(options: {
    "sheet": string;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.open_window"(options: {
    "view": number;
  }): unknown;
  /** Window command. */
  "view.orbit_mode"(options: {
    "on"?: boolean;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.pan_mode"(options: {
    "on"?: boolean;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.rename_preset"(options: {
    "name": string;
    "preset": string;
  }): unknown;
  /** Window command. */
  "view.reorder"(options: {
    "target": number;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.reveal_counterpart"(options: {
    "view": number;
  }): unknown;
  /** Window command. */
  "view.save_preset"(options: {
    "name": string;
    "replace"?: boolean;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.select"(options: {
    "items": {
      "bus_entries"?: Array<string>;
      "buses"?: Array<string>;
      "graphics"?: Array<string>;
      "hierarchical_labels"?: Array<string>;
      "net_labels"?: Array<string>;
      "no_connects"?: Array<({
        "junction"?: never;
        "part": string;
        "terminal": string;
      } | {
        "junction": string;
        "part"?: never;
        "terminal"?: never;
      })>;
      "sheet_pins"?: Array<string>;
      "sheets"?: Array<string>;
      "symbols": Array<string>;
      "wires": Array<string>;
    };
    "view": number;
  }): unknown;
  /** Window command. */
  "view.select_connectivity"(options: {
    "expected_revision": number;
    "history_root_revision": number;
    "target": ({
      "footprint"?: never;
      "id"?: never;
      "index": number;
      "kind": "net";
      "pad"?: never;
    } | {
      "footprint": string;
      "id"?: never;
      "index"?: never;
      "kind": "pad";
      "pad": string;
    } | {
      "footprint"?: never;
      "id": string;
      "index"?: never;
      "kind": "copper";
      "pad"?: never;
    });
    "view": number;
  }): unknown;
  /** Window command. */
  "view.select_footprints"(options: {
    "element"?: ("footprint" | "reference");
    "footprints": Array<string>;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.select_inspection"(options: {
    "expected_revision": number;
    "history_root_revision": number;
    "mode"?: ("replace" | "add" | "toggle");
    "targets": Array<(object & ({
      "board"?: never;
      "footprint"?: never;
      "kind": "terminal";
      "pad"?: never;
      "project": string;
      "sheet": string;
      "symbol": string;
      "terminal": string;
    } | {
      "board": string;
      "footprint": string;
      "kind": "pad";
      "pad": string;
      "project": string;
      "sheet"?: never;
      "symbol"?: never;
      "terminal"?: never;
    }))>;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.set_board_flipped"(options: {
    "flipped": boolean;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.set_dim_inactive_layers"(options: {
    "dim": boolean;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.set_force_vectors"(options: {
    "view": number;
    "visible": boolean;
  }): unknown;
  /** Window command. */
  "view.set_grid"(options: {
    "snap"?: boolean;
    "spacing_nm"?: number;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.set_layer"(options: {
    "active"?: boolean;
    "layer": string;
    "view": number;
    "visible"?: boolean;
  }): unknown;
  /** Window command. */
  "view.set_layer_color"(options: {
    "color": (string | null);
    "layer": string;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.set_layer_visibility"(options: {
    "mode": ("all" | "active");
    "view": number;
  }): unknown;
  /** Window command. */
  "view.set_net_color"(options: {
    "color": (string | null);
    "net": string;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.set_net_colors_visibility"(options: {
    "view": number;
    "visible": boolean;
  }): unknown;
  /** Window command. */
  "view.set_net_names_visibility"(options: {
    "view": number;
    "visible": boolean;
  }): unknown;
  /** Window command. */
  "view.set_panel_position"(options: {
    "height"?: number;
    "panel": ("layers" | "properties" | "selection_filters" | "preview" | "net_inspector" | "comments" | "pour_inspector" | "browser");
    "position": ("left" | "right" | "floating");
    "view": number;
    "width"?: number;
    "x"?: number;
    "y"?: number;
  }): unknown;
  /** Window command. */
  "view.set_ratsnest_class"(options: {
    "action": ("hide" | "show" | "only" | "all");
    "class"?: string;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.set_ratsnest_class_color"(options: {
    "class": string;
    "color": (string | null);
    "view": number;
  }): unknown;
  /** Window command. */
  "view.set_ratsnest_net"(options: {
    "action": ("hide" | "show" | "only" | "all");
    "net"?: string;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.set_ratsnest_visibility"(options: {
    "view": number;
    "visible": boolean;
  }): unknown;
  /** Window command. */
  "view.set_relation_visibility"(options: {
    "dimensions"?: boolean;
    "relations"?: boolean;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.set_render_card"(options: {
    "card": ("browser" | "layers" | "visibility_filters" | "models");
    "collapsed": boolean;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.set_render_opacity"(options: {
    "filter"?: ("substrate" | "tracks" | "pours" | "smd" | "through_hole" | "vias" | "plating" | "components");
    "layer"?: string;
    "percent": number;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.set_render_orientation"(options: {
    "orientation": ("isometric" | "top" | "bottom" | "front" | "back" | "left" | "right");
    "view": number;
  }): unknown;
  /** Window command. */
  "view.set_render_visibility"(options: {
    "filter": ("substrate" | "tracks" | "pours" | "smd" | "through_hole" | "vias" | "components" | "plating" | "layout_copper_colors");
    "view": number;
    "visible": boolean;
  }): unknown;
  /** Window command. */
  "view.set_selection_filters"(options: {
    "collapsed"?: boolean;
    "footprints"?: boolean;
    "graphics"?: boolean;
    "include_locked"?: boolean;
    "labels"?: boolean;
    "no_connects"?: boolean;
    "open"?: boolean;
    "pads"?: boolean;
    "pins"?: boolean;
    "sheets"?: boolean;
    "symbols"?: boolean;
    "tracks"?: boolean;
    "vias"?: boolean;
    "view": number;
    "wires"?: boolean;
  }): unknown;
  /** Window command. */
  "view.set_test_point_visibility"(options: {
    "view": number;
    "visible": boolean;
  }): unknown;
  /** Window command. */
  "view.set_workspace"(options: {
    "placement"?: ("here" | "beside" | "window");
    "view": number;
    "workspace": ("schematic" | "board");
  }): unknown;
  /** Window command. */
  "view.split"(options: {
    "split": boolean;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.zoom"(options: {
    "view": number;
    "zoom_percent": number;
  }): unknown;
  /** Window command. */
  "view.zoom_mode"(options: {
    "on"?: boolean;
    "view": number;
  }): unknown;
  /** Window command. */
  "view.zoom_to_selection"(options: {
    "view": number;
  }): unknown;
  /** Window command. */
  "window.close"(options: {
    "window": number;
  }): unknown;
  /** Window command. */
  "window.set_browser_node"(options: {
    "node": string;
    "open": boolean;
    "window": number;
  }): unknown;
  /** Window command. */
  "window.set_catalog_collection"(options: {
    "collection": string;
    "window": number;
  }): unknown;
  /** Window command. */
  "window.set_catalog_mode"(options: {
    "mode": ("expanded" | "compact");
    "repeat"?: boolean;
    "window": number;
  }): unknown;
  /** Window command. */
  "window.set_catalog_query"(options: {
    "query": string;
    "window": number;
  }): unknown;
  /** Window command. */
  "window.set_net_inspector_query"(options: {
    "query": string;
    "window": number;
  }): unknown;
  /** Window command. */
  "window.set_net_inspector_row"(options: {
    "net": string;
    "open": boolean;
    "section": ("connected" | "across_sheets");
    "window": number;
  }): unknown;
  /** Window command. */
  "window.set_panel"(options: {
    "collapsed"?: boolean;
    "open"?: boolean;
    "panel": ("browser" | "parts" | "nets" | "comments" | "properties" | "selection_filters" | "layers" | "pours");
    "window": number;
  }): unknown;
  /** Window command. */
  "window.set_ribbon_tab"(options: {
    "tab": ("capture" | "layout" | "sheets" | "analyze" | "libraries" | "manage" | "route" | "draw" | "manufacture" | "view");
    "window": number;
  }): unknown;
}
