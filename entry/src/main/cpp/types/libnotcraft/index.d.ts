export const init: (config: string, callback: (id: number, message: string, data: ArrayBuffer) => void) => void;
export const input: (event: string) => void;
// Reply to a native request (file picker / save) with id, success, text and payload bytes.
export const reply: (id: number, ok: boolean, text: string, data: ArrayBuffer) => void;
// Open an in-memory document (bytes carried inline).
export const open: (name: string, data: ArrayBuffer) => void;
export const active: (active: boolean) => void;
export const close: () => void;