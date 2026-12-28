/** The app-wide shortcuts: what a key press means, whatever view shows. */

export type AppKeyAction = "toggle-mixer" | "undo" | "redo" | "toggle-play";

export interface AppKeyEvent {
  key: string;
  ctrlKey: boolean;
  metaKey: boolean;
  shiftKey: boolean;
}

/**
 * The action for a key press, or null. `modalOpen` (a dialog covers the app) turns every key off:
 * the shortcuts would edit the project behind it, which the user cannot see. `typing` (focus is in
 * a text field) leaves the editing keys to the field; `onButton` leaves Space to the button.
 */
export function appKeyAction(
  event: AppKeyEvent,
  context: { modalOpen?: boolean; typing?: boolean; onButton?: boolean } = {},
): AppKeyAction | null {
  if (context.modalOpen) return null;
  const command = event.ctrlKey || event.metaKey;
  const key = event.key.toLowerCase();
  if (event.key === "F3" && !command) return "toggle-mixer";
  if (command && !context.typing && (key === "z" || key === "y")) {
    return key === "y" || event.shiftKey ? "redo" : "undo";
  }
  if (event.key === " " && !command && !context.typing && !context.onButton) return "toggle-play";
  return null;
}
