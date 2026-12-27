/** Whether a dialog covers the editors, whose window key handlers must then do nothing. */
export function modalOpen(): boolean {
  return document.querySelector('[aria-modal="true"]') !== null;
}
