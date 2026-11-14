// C entry points around embedded GNS.

#include <cstdint>
#include <cstring>
#include <atomic>
#include <map>
#include <mutex>

#include <steam/isteamnetworkingmessages.h>
#include <steam/isteamnetworkingsockets.h>
#include <steam/isteamnetworkingutils.h>
#include <steam/steamnetworkingcustomsignaling.h>
#include <steam/steamnetworkingsockets.h>

typedef void (*AureliaPost)(int32_t id, const void *data, int32_t size);

static AureliaPost g_post = nullptr;

// Forward any callback struct.
template <typename T> static void forward(T *info) {
	if (g_post && info)
		g_post(T::k_iCallback, info, (int32_t)sizeof(T));
}

typedef void (*AureliaSignal)(uint64_t peer, const void *data, int32_t size);

static AureliaSignal g_signal = nullptr;

// Hands GNS signals to the daemon.
class AureliaSignaling final : public ISteamNetworkingConnectionSignaling {
public:
	explicit AureliaSignaling(uint64_t peer) : m_peer(peer) {}
	bool SendSignal(HSteamNetConnection, const SteamNetConnectionInfo_t &, const void *msg,
			int len) override {
		AureliaSignal send = g_signal;
		if (!send || !msg || len <= 0)
			return false;
		send(m_peer, msg, (int32_t)len);
		return true;
	}
	void Release() override { delete this; }

private:
	uint64_t m_peer;
};

// Steam peers only.
static ISteamNetworkingConnectionSignaling *
create_signaling(ISteamNetworkingSockets *, const SteamNetworkingIdentity &peer, int, int) {
	uint64_t id = peer.GetSteamID64();
	if (!id || !g_signal)
		return nullptr;
	return new AureliaSignaling(id);
}

// Context for one received signal.
class AureliaRecvContext final : public ISteamNetworkingSignalingRecvContext {
public:
	ISteamNetworkingConnectionSignaling *
	OnConnectRequest(HSteamNetConnection, const SteamNetworkingIdentity &peer, int) override {
		return create_signaling(nullptr, peer, 0, 0);
	}
	void SendRejectionSignal(const SteamNetworkingIdentity &peer, const void *msg,
				 int len) override {
		uint64_t id = peer.GetSteamID64();
		AureliaSignal send = g_signal;
		if (id && send && msg && len > 0)
			send(id, msg, (int32_t)len);
	}
};

// Legacy ISteamNetworking callbacks wanted.
static std::atomic<bool> g_legacy{false};
static const int32_t P2P_SESSION_REQUEST = 1202;
static const int32_t P2P_SESSION_CONNECT_FAIL = 1203;
static const uint8_t P2P_ERROR_TIMEOUT = 4;

static void session_request(SteamNetworkingMessagesSessionRequest_t *info) {
	forward(info);
	uint64_t peer = info ? info->m_identityRemote.GetSteamID64() : 0;
	if (g_post && g_legacy && peer)
		g_post(P2P_SESSION_REQUEST, &peer, (int32_t)sizeof(peer));
}

static void session_failed(SteamNetworkingMessagesSessionFailed_t *info) {
	forward(info);
	uint64_t peer = info ? info->m_info.m_identityRemote.GetSteamID64() : 0;
	if (!g_post || !g_legacy || !peer)
		return;
	// SteamID then error: 9 bytes.
	uint8_t data[9];
	std::memcpy(data, &peer, sizeof(peer));
	data[8] = P2P_ERROR_TIMEOUT;
	g_post(P2P_SESSION_CONNECT_FAIL, data, (int32_t)sizeof(data));
}

// Messages read ahead per channel.
static std::mutex g_pending_lock;
static std::map<int, SteamNetworkingMessage_t *> g_pending;

static SteamNetworkingIdentity steam_identity(uint64_t steam_id) {
	SteamNetworkingIdentity identity;
	identity.Clear();
	identity.SetSteamID64(steam_id);
	return identity;
}

// Next message on `channel`, kept pending.
static SteamNetworkingMessage_t *peek(ISteamNetworkingMessages *msgs, int channel) {
	auto it = g_pending.find(channel);
	if (it != g_pending.end())
		return it->second;
	SteamNetworkingMessage_t *msg = nullptr;
	if (msgs->ReceiveMessagesOnChannel(channel, &msg, 1) != 1 || !msg)
		return nullptr;
	g_pending[channel] = msg;
	return msg;
}

extern "C" {

// Routes P2P signaling through `send`.
__attribute__((visibility("hidden"))) bool aurelia_gns_set_signaling(AureliaSignal send) {
	g_signal = send;
	return SteamNetworkingUtils_LibV4()->SetGlobalConfigValuePtr(
		k_ESteamNetworkingConfig_Callback_CreateConnectionSignaling,
		(void *)create_signaling);
}

__attribute__((visibility("hidden"))) bool aurelia_gns_received_signal(const void *msg,
								      int32_t len) {
	if (!msg || len <= 0)
		return false;
	AureliaRecvContext context;
	return SteamNetworkingSockets_LibV12()->ReceivedP2PCustomSignal(msg, len, &context);
}

// ICE policy and optional STUN list.
__attribute__((visibility("hidden"))) bool aurelia_gns_configure(int32_t ice_enable,
								const char *stun) {
	ISteamNetworkingUtils *utils = SteamNetworkingUtils_LibV4();
	bool ok = utils->SetGlobalConfigValueInt32(
		k_ESteamNetworkingConfig_P2P_Transport_ICE_Enable, ice_enable);
	if (stun && *stun)
		ok = utils->SetGlobalConfigValueString(
			     k_ESteamNetworkingConfig_P2P_STUN_ServerList, stun) && ok;
	return ok;
}

// Test helper: P2P connect by SteamID.
__attribute__((visibility("hidden"))) uint32_t aurelia_gns_connect_p2p(void *sockets,
								      uint64_t steam_id) {
	auto *s = static_cast<ISteamNetworkingSockets *>(sockets);
	SteamNetworkingIdentity peer;
	peer.Clear();
	peer.SetSteamID64(steam_id);
	return s->ConnectP2P(peer, 0, 0, nullptr);
}

// Test helper: read a global int.
__attribute__((visibility("hidden"))) int32_t aurelia_gns_global_int(int32_t key) {
	int32_t value = 0;
	size_t size = sizeof(value);
	ESteamNetworkingConfigDataType type;
	SteamNetworkingUtils_LibV4()->GetConfigValue((ESteamNetworkingConfigValue)key,
						     k_ESteamNetworkingConfig_Global, 0, &type,
						     &value, &size);
	return value;
}

__attribute__((visibility("hidden"))) bool
aurelia_gns_init(uint64_t steam_id, AureliaPost post, char *err, int32_t err_len) {
	g_post = post;
	SteamNetworkingIdentity identity;
	identity.Clear();
	identity.SetSteamID64(steam_id);
	SteamNetworkingErrMsg msg;
	msg[0] = '\0';
	if (!GameNetworkingSockets_Init(&identity, msg)) {
		if (err && err_len > 0) {
			std::strncpy(err, msg, (size_t)err_len - 1);
			err[err_len - 1] = '\0';
		}
		return false;
	}
	ISteamNetworkingUtils *utils = SteamNetworkingUtils_LibV4();
	utils->SetGlobalCallback_SteamNetConnectionStatusChanged(
		forward<SteamNetConnectionStatusChangedCallback_t>);
	utils->SetGlobalCallback_SteamNetAuthenticationStatusChanged(
		forward<SteamNetAuthenticationStatus_t>);
	utils->SetGlobalCallback_SteamRelayNetworkStatusChanged(
		forward<SteamRelayNetworkStatus_t>);
	utils->SetGlobalCallback_MessagesSessionRequest(session_request);
	utils->SetGlobalCallback_MessagesSessionFailed(session_failed);
	return true;
}

__attribute__((visibility("hidden"))) void *aurelia_gns_sockets() {
	return SteamNetworkingSockets_LibV12();
}

__attribute__((visibility("hidden"))) void *aurelia_gns_utils() {
	return SteamNetworkingUtils_LibV4();
}

// GNS creation races; serialize it.
static std::mutex g_messages_lock;

__attribute__((visibility("hidden"))) void *aurelia_gns_messages() {
	std::lock_guard<std::mutex> lock(g_messages_lock);
	return SteamNetworkingMessages_LibV2();
}

__attribute__((visibility("hidden"))) void aurelia_gns_run_callbacks() {
	SteamNetworkingSockets_LibV12()->RunCallbacks();
}

// Legacy P2P over ISteamNetworkingMessages.

__attribute__((visibility("hidden"))) void aurelia_p2p_enable() { g_legacy = true; }

__attribute__((visibility("hidden"))) bool aurelia_p2p_send(void *messages, uint64_t peer,
							   const void *data, uint32_t len,
							   int32_t flags, int32_t channel) {
	auto *msgs = static_cast<ISteamNetworkingMessages *>(messages);
	SteamNetworkingIdentity identity = steam_identity(peer);
	return msgs->SendMessageToUser(identity, data, len, flags, channel) == k_EResultOK;
}

__attribute__((visibility("hidden"))) bool
aurelia_p2p_available(void *messages, int32_t channel, uint32_t *size) {
	std::lock_guard<std::mutex> lock(g_pending_lock);
	SteamNetworkingMessage_t *msg =
		peek(static_cast<ISteamNetworkingMessages *>(messages), channel);
	if (!msg)
		return false;
	if (size)
		*size = (uint32_t)msg->m_cbSize;
	return true;
}

// Truncates to `cap`, reports full size.
__attribute__((visibility("hidden"))) bool aurelia_p2p_read(void *messages, int32_t channel,
							   void *dest, uint32_t cap,
							   uint32_t *size, uint64_t *peer) {
	std::lock_guard<std::mutex> lock(g_pending_lock);
	SteamNetworkingMessage_t *msg =
		peek(static_cast<ISteamNetworkingMessages *>(messages), channel);
	if (!msg)
		return false;
	g_pending.erase(channel);
	uint32_t full = (uint32_t)msg->m_cbSize;
	if (dest && cap)
		std::memcpy(dest, msg->m_pData, full < cap ? full : cap);
	if (size)
		*size = full;
	if (peer)
		*peer = msg->m_identityPeer.GetSteamID64();
	msg->Release();
	return true;
}

__attribute__((visibility("hidden"))) bool aurelia_p2p_accept(void *messages, uint64_t peer) {
	auto *msgs = static_cast<ISteamNetworkingMessages *>(messages);
	return msgs->AcceptSessionWithUser(steam_identity(peer));
}

__attribute__((visibility("hidden"))) bool aurelia_p2p_close(void *messages, uint64_t peer,
							    int32_t channel) {
	auto *msgs = static_cast<ISteamNetworkingMessages *>(messages);
	SteamNetworkingIdentity identity = steam_identity(peer);
	if (channel < 0)
		return msgs->CloseSessionWithUser(identity);
	return msgs->CloseChannelWithUser(identity, channel);
}

// Session state, legacy fields out.
__attribute__((visibility("hidden"))) bool
aurelia_p2p_state(void *messages, uint64_t peer, int32_t *state, int32_t *queued,
		  uint32_t *ip, uint16_t *port) {
	auto *msgs = static_cast<ISteamNetworkingMessages *>(messages);
	SteamNetConnectionInfo_t info;
	SteamNetConnectionRealTimeStatus_t status;
	std::memset(&info, 0, sizeof(info));
	std::memset(&status, 0, sizeof(status));
	ESteamNetworkingConnectionState st =
		msgs->GetSessionConnectionInfo(steam_identity(peer), &info, &status);
	*state = (int32_t)st;
	*queued = status.m_cbPendingReliable + status.m_cbPendingUnreliable;
	*ip = info.m_addrRemote.GetIPv4();
	*port = info.m_addrRemote.m_port;
	return st != k_ESteamNetworkingConnectionState_None;
}

// Test helpers below.

__attribute__((visibility("hidden"))) int32_t aurelia_gns_auth_status(void *sockets) {
	auto *s = static_cast<ISteamNetworkingSockets *>(sockets);
	return (int32_t)s->GetAuthenticationStatus(nullptr);
}

__attribute__((visibility("hidden"))) bool
aurelia_gns_socket_pair(void *sockets, uint32_t *a, uint32_t *b) {
	auto *s = static_cast<ISteamNetworkingSockets *>(sockets);
	return s->CreateSocketPair(a, b, true, nullptr, nullptr);
}

__attribute__((visibility("hidden"))) bool
aurelia_gns_send(void *sockets, uint32_t conn, const void *data, uint32_t len) {
	auto *s = static_cast<ISteamNetworkingSockets *>(sockets);
	return s->SendMessageToConnection(conn, data, len,
					  k_nSteamNetworkingSend_Reliable,
					  nullptr) == k_EResultOK;
}

__attribute__((visibility("hidden"))) int32_t
aurelia_gns_receive(void *sockets, uint32_t conn, void *out, int32_t cap) {
	auto *s = static_cast<ISteamNetworkingSockets *>(sockets);
	SteamNetworkingMessage_t *msg = nullptr;
	if (s->ReceiveMessagesOnConnection(conn, &msg, 1) != 1)
		return -1;
	int32_t len = (int32_t)msg->m_cbSize;
	if (len > cap)
		len = cap;
	std::memcpy(out, msg->m_pData, (size_t)len);
	msg->Release();
	return len;
}

__attribute__((visibility("hidden"))) bool aurelia_gns_close(void *sockets, uint32_t conn) {
	auto *s = static_cast<ISteamNetworkingSockets *>(sockets);
	return s->CloseConnection(conn, 0, nullptr, false);
}

__attribute__((visibility("hidden"))) int32_t aurelia_gns_relay_status(void *utils) {
	auto *u = static_cast<ISteamNetworkingUtils *>(utils);
	u->InitRelayNetworkAccess();
	return (int32_t)u->GetRelayNetworkStatus(nullptr);
}

} // extern "C"
