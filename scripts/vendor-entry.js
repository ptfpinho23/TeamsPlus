// The only third-party code in Teams+'s interface: Microsoft's calling library, loaded by the
// call window alone. Everything else in ui/ is plain files with no build step.
export { CallClient, VideoStreamRenderer, LocalVideoStream, Features } from "@azure/communication-calling";
export { AzureCommunicationTokenCredential } from "@azure/communication-common";
