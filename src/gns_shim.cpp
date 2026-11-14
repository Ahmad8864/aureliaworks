// C entry points around embedded GNS.

#include <cstdint>
#include <cstring>

#include <steam/isteamnetworkingmessages.h>
#include <steam/isteamnetworkingsockets.h>
#include <steam/isteamnetworkingutils.h>
#include <steam/steamnetworkingsockets.h>

typedef void (*AureliaPost)(int32_t id, const void *data, int32_t size);

static AureliaPost g_post = nullptr;

// Forward any callback struct.
template <typename T> static void forward(T *info) {
	if (g_post && info)
		g_post(T::k_iCallback, info, (int32_t)sizeof(T));
}

extern "C" {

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
