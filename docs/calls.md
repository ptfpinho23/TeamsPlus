# Calls inside Teams+

[Back to the README](../README.md)

This part is optional and experimental. Without it, calls open in the Microsoft Teams app as before.

Microsoft has no public API for a desktop app to carry Teams audio and video directly. The one
supported route is Azure Communication Services (ACS), whose calling library can sign in as a
Teams user and place and receive Teams calls. Before you set it up, know that:

- **It has not been tested against a real ACS resource.** It was built against Microsoft's
  documentation and the library's own type definitions, and tested with a stand-in for the
  library. Expect to fix things on first contact.
- **Microsoft does not list embedded web views as supported** for the calling library (it
  supports Chrome, Edge and Safari as browsers). It may or may not work in WebView2 on Windows
  and WKWebView on macOS. On Linux the system web view cannot carry live audio and video, so
  calls always open in the Microsoft Teams app there.
- **ACS is being retired as a standalone product on 30 September 2028**, and the calling
  library is among the parts that will change before then. Treat this as something that works
  for a couple of years, not for ever.
- **Microsoft bills the ACS resource** for call minutes (at the time of writing, $0.004 per
  participant per minute for calls placed through the library), and some kinds of call may need
  a Teams Phone licence for the user. Check the current ACS pricing and licensing pages.
- If a call cannot be placed, the call window says why and offers **Open in Microsoft Teams instead**.

Set-up, once per organisation:

1. In the Azure portal, create a **Communication Services** resource. Copy its **endpoint**
   (`https://<name>.communication.azure.com`) and one **access key** (under **Keys**).
2. In the app registration, open **API permissions → Add a permission → APIs my organization
   uses**, search for **Azure Communication Services**, and add the delegated permissions
   `Teams.ManageCalls` and `Teams.ManageChats`. Grant admin consent. If the API is not listed,
   an administrator creates it once:
   `New-MgServicePrincipal -AppId "1fd5118e-2576-4263-8130-9503064c837a"`.
3. In Teams+, open the account menu → **Call settings…** and choose one of:
   - **For yourself:** enter the endpoint and the access key. The key is kept in the operating
     system's credential store and used only by Teams+'s Rust side to exchange your Microsoft
     sign-in for a short-lived calling token. An access key gives full control of the ACS
     resource, so do not hand it to other people.
   - **For a team:** leave the key empty and enter the address of a token server you run. Teams+
     sends `POST <address>` with `Authorization: Bearer <the user's token for the ACS API>` and
     the JSON body `{"userId": "<the user's object ID>"}`, and expects
     `{"token": "...", "expiresOn": "<ISO 8601 time>"}` back. The server holds the access key,
     checks the bearer token, and calls ACS's "exchange Teams user access token" operation.
     Teams+ does not include such a server.
4. Sign out of Teams+ and sign in again once, so Microsoft can ask you to allow calls.

**Ring in Teams+ for incoming calls** keeps the call window loaded in the background, signed in
to the calling service, so incoming calls ring in Teams+. It costs memory (the calling library
stays loaded), which is why it is off by default; with it off, incoming calls ring in the Teams
app as usual.
