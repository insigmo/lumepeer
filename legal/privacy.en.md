# Lumepeer Privacy Policy

Version of {{effective_date}}

This Privacy Policy explains what personal data is processed when you use the Lumepeer remote desktop software (the "Software"), by whom, why, for how long, and what rights you have. It is written to meet the information requirements of Articles 13 and 14 of the EU General Data Protection Regulation (GDPR) and of Federal Law No. 152-FZ of the Russian Federation "On Personal Data", and applies to everyone who uses the Software as a guest or as a host, or who buys a paid license.

The short version: **the content of your sessions — screen, input, files, clipboard, sound, chat and command line — travels end-to-end encrypted directly between the two devices, or through a relay that cannot decrypt it. We never see it and do not store it.** To make connections and to check paid licenses, the Software necessarily exchanges a few technical identifiers with network services, listed in Section 4. The Software contains no advertising, no analytics and no telemetry.

## 1. Who is responsible (controller / operator)

The controller (in the terms of 152-FZ, the operator) of the personal data described in this Policy is:

{{holder}}

Address: {{address}}

E-mail for all privacy questions and requests: {{email}}

We have not appointed a data protection officer, because the law does not require one for the processing described here. If we appoint one, or a representative in the European Union or another country, their contact details will be published in this Policy.

When you use the Software to access another person's computer, you may see or receive personal data of that person or of others. For that data, **you** decide what is processed and why; we are neither its controller nor a processor acting for you (Section 10).

## 2. Definitions

"Device" is a computer on which the Software is installed. "Device Identity" (node ID) is the public key the Software generates for each installation; it does not contain your name, your hardware serial numbers or your location. "Host" is the device being accessed and "Guest" the device accessing it. "Session" is any connection between them. "Account Key" is the key with which a paid license is activated. "Relay" is a server that forwards encrypted traffic when two devices cannot connect directly.

## 3. What the Software does not do

- It does not collect or send to us the content of sessions: picture, sound, keystrokes, mouse movement, files, clipboard, chat messages or command-line input and output.
- It does not use advertising identifiers, analytics or usage tracking, and sends no telemetry or crash reports.
- It does not ask for your name, phone number or postal address to use the free plan.
- It does not use cookies. The Software stores its interface preferences (such as theme and language) only on your device.
- It does not sell personal data or use it for profiling or marketing.

## 4. What data is processed, for what purpose and on what legal basis

### 4.1. Establishing a session

**Data:** the Device Identity of both devices; their IP addresses and port numbers (public and local); the relay address each device uses; technical connection parameters; the invite code you exchange with the other party (it carries the host's Device Identity and connection addresses).

**Purpose:** to find the other device on the internet and to establish an encrypted connection to it — the core function of the Software you asked for.

**Who receives it:** the other device; and, depending on the network, the services listed in Section 5.1–5.5.

**Legal basis:** performance of the license agreement you entered into by using the Software (GDPR Art. 6(1)(b); 152-FZ Art. 6(1)(5)).

### 4.2. The session itself

**Data:** everything shared in the session (screen picture, sound, input, files, clipboard, chat, command line), plus the device name and operating system each device shows to the other (so that you see "Anna's laptop, Windows" rather than a code).

**Purpose:** to provide the remote access both parties agreed to.

**Who receives it:** only the other party's device. It is encrypted end to end with keys known only to the two devices; a relay forwarding it sees only encrypted packets. We have no access to it.

**Legal basis:** performance of the license agreement (GDPR Art. 6(1)(b); 152-FZ Art. 6(1)(5)). The host decides in each case what to allow, and can withdraw any permission or end the session at any moment.

### 4.3. Update checks

**Data:** your IP address, the time of the request, and the technical request data a web client sends (such as the update channel and the version being requested).

**Purpose:** to find, download and verify updates of the Software, which keeps it secure.

**Who receives it:** the update server. By default updates are published on GitHub (GitHub, Inc., USA), which processes these data under its own privacy statement.

**Legal basis:** our legitimate interest, and yours, in keeping the Software secure and up to date (GDPR Art. 6(1)(f)); performance of the license agreement (152-FZ Art. 6(1)(5)).

### 4.4. Paid licenses

**Data:** the Account Key; the identifier, plan and end date of the license; the Device Identities of the devices on which the license is activated (up to four); the time each device was activated and last checked the license; the signature each request carries; the IP address from which the request arrives (processed by the server to answer the request and not stored by the license server's own application).

**Purpose:** to activate a paid license, to check that it is valid (at start-up and about five times a day), to let you see and remove the devices attached to it, and to prevent the license from being used on more devices than paid for.

**Who receives it:** our license server ({{servers_en}}) and its hosting provider acting on our instructions.

**Legal basis:** performance of the license agreement (GDPR Art. 6(1)(b); 152-FZ Art. 6(1)(5)); our legitimate interest in preventing misuse of licenses (GDPR Art. 6(1)(f)).

### 4.5. Purchases

When you buy a paid license, the payment is processed by the payment provider named at the point of sale, which acts as an independent controller of your payment data under its own privacy policy. We receive from it only what we need to deliver the license and to keep the accounting records the law requires: an order number, the plan and period, the amount, the currency, your country and the e-mail address to which the Account Key is sent. We never receive your full card details.

**Legal basis:** performance of the contract (GDPR Art. 6(1)(b); 152-FZ Art. 6(1)(5)); compliance with tax and accounting obligations (GDPR Art. 6(1)(c); 152-FZ Art. 6(1)(2)).

### 4.6. Support and correspondence

If you write to us, we process your e-mail address, your message and whatever you choose to include, in order to answer you. **Legal basis:** our legitimate interest in answering requests (GDPR Art. 6(1)(f)) or, where the request concerns your license, performance of the contract (GDPR Art. 6(1)(b)); 152-FZ Art. 6(1)(5) and, where needed, your consent given by writing to us (152-FZ Art. 6(1)(1)). Please do not send us passwords, invite codes or your Account Key unless we ask for the Account Key to identify your license.

### 4.7. Data that stays on your device

The Software keeps the following only on your own device; we cannot access any of it:

- **Diagnostic log** — technical events of the Software, written so that it contains no session content, no IP addresses, no Device Identities in clear, no invite codes, passwords, tokens, file names or keystrokes. It is rotated after 7 days or 100 MiB, whichever comes first.
- **Audit log** of the host — who connected and what was allowed, with the other device identified only by a pseudonym; kept for 30 days and then deleted automatically. You can export or erase it in the settings.
- **Address book** of saved devices, the device's cryptographic keys and the unattended-access password (stored in the operating system's protected key store), the license token, and the daily free-plan usage counter — kept until you delete them or uninstall the Software.
- **Recordings** of sessions, only if you start a recording — kept where you save them until you delete them.

## 5. Third-party network services used to connect

To work without central servers in the path of your sessions, the Software uses the following services. Each of them can see, at most, the IP address of your device and the technical identifiers listed; none of them can read the content of a session.

5.1. **Relay servers.** When two devices cannot connect directly, their encrypted traffic is forwarded through a relay. Official builds use our own relay ({{servers_en}}) where one is configured; otherwise, and in builds that are not configured with ours, the public relays of number 0, Inc. (n0, the developer of the iroh networking library; servers in Europe, North America and Asia). The relay sees the Device Identities and IP addresses of the two devices, the time and the volume of encrypted traffic.

5.2. **Address lookup by n0.** Each device publishes a signed record linking its Device Identity to the relay it uses, through the address lookup service of number 0, Inc., so that a guest that knows only the host's Device Identity can find it.

5.3. **Public distributed hash table (BitTorrent Mainline DHT).** A host publishes a record signed with its key that maps its Device Identity to its current IP addresses, so that a guest holding its invite code can find it after the host's address changes. This network is public and run by independent participants: anyone who knows a host's Device Identity (that is, anyone holding its invite code) can read its current IP addresses. Treat your invite code accordingly, and renew it in the Software if it has reached the wrong hands.

5.4. **Public Nostr relays.** To let a host answer a guest quickly, the two devices exchange short signalling messages through several independent public Nostr relays. The messages are encrypted with a key derived from the invite code and published on a random topic, and the event type used is one relays forward without storing. The relays see the IP address of the connecting device and encrypted data.

5.5. **Public STUN servers** (operated by Cloudflare, Google, Nextcloud and sipgate). They tell a device how its address looks from the internet. They see the device's IP address and port.

5.6. **Update server** — Section 4.3.

## 6. Recipients

Personal data is disclosed only to: the other party of a session (Section 4.2); the network services in Section 5; the hosting provider of our servers, as our processor; the payment provider (Section 4.5); our professional advisers under a duty of confidentiality; and public authorities where the law obliges us to disclose data. We do not sell or rent personal data.

## 7. International transfers

The services in Section 5 are operated by companies and individuals in many countries, including countries outside the European Economic Area and outside the Russian Federation that may not offer an equivalent level of protection (for example the United States). Transfers to them are necessary to perform the contract you asked for — establishing a connection across the internet — (GDPR Art. 49(1)(b); 152-FZ Art. 12(4)(4)), and, where a recipient is certified under the EU–U.S. Data Privacy Framework or has signed Standard Contractual Clauses, also rely on those safeguards. Our own servers are located in {{servers_en}}. You can ask us for more information about the safeguards at {{email}}.

## 8. How long data is kept

- Session content: not stored by us at all.
- Relay and connection data: held by the relay only in memory for the duration of a connection.
- License data (Account Key, license, attached Device Identities, last check): for as long as the license is active, and deleted no later than twelve (12) months after it ends or is revoked; a device you remove from a license is deleted from the server at once.
- Purchase records: for the period required by tax and accounting law (in many countries up to ten years).
- Correspondence: up to three (3) years after the last message, unless needed longer to establish or defend legal claims.
- Server logs: our servers record errors and service events and do not log the IP addresses of users as a matter of routine; logs are rotated and normally kept no longer than thirty (30) days.
- Data on your device: Section 4.7.

## 9. How we protect data

Sessions are encrypted end to end with modern cryptography (QUIC with TLS 1.3 and keys bound to the devices' identities). License requests are signed with the device key, and license tokens are signed by the server. Secrets on the device are kept in the operating system's protected key store. Access to our servers is limited to the people who operate them. No system is perfectly secure; if a personal data breach is likely to put your rights at risk, we will inform you and the competent authority as the law requires.

## 10. When you access someone else's computer

Lumepeer may only be used to access a computer with the consent of its owner or user (see the License Agreement). If you use it in your work — for example to support customers or colleagues — you are the controller of the personal data you see or receive in sessions, and you are responsible for having a legal basis, informing the people concerned and keeping any recordings lawfully.

## 11. Your rights

Under the GDPR and 152-FZ you have the right to:

- obtain confirmation of whether we process your personal data and receive a copy of it (right of access);
- have inaccurate data corrected (rectification);
- have your data erased (erasure), and have processing restricted;
- receive the data you provided in a structured, machine-readable format (portability);
- object to processing based on our legitimate interests;
- withdraw any consent you gave, without affecting the lawfulness of processing before the withdrawal;
- not be subject to a decision based solely on automated processing that produces legal effects for you — we make no such decisions (the automatic license check only decides whether the free-plan limit applies);
- lodge a complaint with a supervisory authority: in the European Union, the data protection authority of your country of residence or work; in the Russian Federation, Roskomnadzor; you may also go to court.

To exercise a right, write to {{email}}. Because we do not know our users' names, please include what lets us find your data: the Account Key or the order number of your paid license. If you use only the free plan, our servers hold no data linked to you. We will answer within one month (under 152-FZ, within ten working days, which may be extended by five working days with a reasoned notice) and may need to confirm your identity first. Exercising your rights is free of charge.

You can also act directly in the Software: remove a device from your license, erase the audit log, delete saved devices and recordings, renew your invite code, or uninstall the Software and delete its data folder (on Windows the uninstaller offers to do so).

## 12. Is providing data required?

Providing the technical data in Sections 4.1–4.3 is necessary for the Software to work: without it no connection or update is possible. Providing the data in Section 4.4 is necessary only to use a paid license; the free plan sends nothing to our license server.

## 13. Children

The Software is not intended for children. We do not knowingly process personal data of children under 16 (or the lower age set by your country's law) other than as a party to a session arranged by their parent or guardian. If you believe a child has given us data, write to {{email}} and we will delete it.

## 14. Changes to this Policy

We may update this Policy when the Software or the law changes. The current version is shipped with the Software and shown in its About screen; the date at the top shows when it last changed. Material changes will be pointed out in the release notes of the version that brings them.

## 15. Contact

{{holder}}, {{address}}

E-mail: {{email}}
