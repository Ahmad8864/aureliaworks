// C entry points around embedded GNS.

#include <cstdint>
#include <cstring>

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
	utils->SetGlobalCallback_MessagesSessionRequest(
		forward<SteamNetworkingMessagesSessionRequest_t>);
	utils->SetGlobalCallback_MessagesSessionFailed(
		forward<SteamNetworkingMessagesSessionFailed_t>);
	return true;
}

__attribute__((visibility("hidden"))) void *aurelia_gns_sockets() {
	return SteamNetworkingSockets_LibV12();
}

__attribute__((visibility("hidden"))) void *aurelia_gns_utils() {
	return SteamNetworkingUtils_LibV4();
}

__attribute__((visibility("hidden"))) void *aurelia_gns_messages() {
	return SteamNetworkingMessages_LibV2();
}

__attribute__((visibility("hidden"))) void aurelia_gns_run_callbacks() {
	SteamNetworkingSockets_LibV12()->RunCallbacks();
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
