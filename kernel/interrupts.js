// Hardware events reach the system through Kernel.dispatch(vector, data).
// Drivers register their handlers in this table, keyed by interrupt line.
export class InterruptTable {
  constructor() {
    this.handlers = new Map();
  }

  // Calls handler(data) for every interrupt of the line and enables the line.
  on(irq, handler) {
    this.handlers.set(0x20 + irq, handler);
    Kernel.irq.enable(irq);
  }

  dispatch(vector, data) {
    const handler = this.handlers.get(vector);
    if (handler) {
      handler(data);
    }
  }
}

export const interrupts = new InterruptTable();
Kernel.dispatch = (vector, data) => interrupts.dispatch(vector, data);
