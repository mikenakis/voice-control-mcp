/** An error meant for the person using Voice Control MCP: its message is shown as is. */
export class VoiceControlError extends Error {
  status: number;
  constructor(message: string, status = 400) {
    super(message);
    this.name = 'VoiceControlError';
    this.status = status;
  }
}
