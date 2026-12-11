from datetime import datetime
from typing import Annotated, Literal

from pydantic import BaseModel, ConfigDict, Field, field_validator, model_serializer, model_validator


class SessionRequestIn(BaseModel):
    model_config = ConfigDict(extra="forbid")

    target_device_id: str = Field(
        min_length=1,
        max_length=36,
        pattern=r"^[A-Za-z0-9][A-Za-z0-9._-]{0,35}$",
    )


class SessionRequestOut(BaseModel):
    request_id: str
    signaling_url: str
    room: str
    status: str


class SessionApprovalIn(BaseModel):
    model_config = ConfigDict(extra="forbid")


class SessionApprovalOut(BaseModel):
    request_id: str
    status: str
    grant_expires_at: datetime
    policy_revision: int
    policy_expires_at: datetime
    intended_peer_id: str


class SessionTransitionIn(BaseModel):
    model_config = ConfigDict(extra="forbid")


class SessionTransitionOut(BaseModel):
    request_id: str
    status: str


WanPermissionScopeV3 = Literal[
    "audio.listen",
    "audio.talk",
    "clipboard.read",
    "clipboard.write",
    "display.multi_view",
    "display.switch",
    "file.read",
    "file.write",
    "input.keyboard",
    "input.pointer",
    "power.restart",
    "power.shutdown",
    "privacy.blank_screen",
    "privacy.block_local_input",
    "screen.view",
    "secure_desktop.control",
    "secure_desktop.view",
    "terminal.open",
]
NormalizedWanToken = Annotated[
    str,
    Field(
        min_length=1,
        max_length=64,
        pattern=r"^[a-z0-9._:+-]{1,64}$",
    ),
]
DeviceSessionId = Annotated[
    str,
    Field(
        min_length=1,
        max_length=36,
        pattern=r"^[A-Za-z0-9][A-Za-z0-9._-]{0,35}$",
    ),
]
PublicDeviceId = Annotated[
    str,
    Field(
        min_length=1,
        max_length=64,
        pattern=r"^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$",
    ),
]


class WanMediaProfileV3(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)

    width: int = Field(ge=1, le=16_384)
    height: int = Field(ge=1, le=16_384)
    fps: int = Field(ge=1, le=240)
    bitrate_mbps: int = Field(ge=1, le=1_000)
    codec: Annotated[
        str,
        Field(
            min_length=1,
            max_length=32,
            pattern=r"^[a-z0-9._:+-]{1,32}$",
        ),
    ]
    decoder_codecs: list[Literal["h264", "hevc", "av1"]] = Field(default_factory=list, max_length=3)
    codec_profile: NormalizedWanToken | None = None
    bit_depth: Literal[8, 10] | None = None
    chroma_subsampling: NormalizedWanToken | None = None
    pixel_format: NormalizedWanToken | None = None
    hdr_enabled: bool | None = None
    color_mode: NormalizedWanToken | None = None
    color_pipeline: NormalizedWanToken | None = None

    @model_validator(mode="after")
    def validate_codec_offer(self):
        if (self.codec == "auto") != bool(self.decoder_codecs):
            raise ValueError("automatic codec selection requires a decoder offer")
        if len(self.decoder_codecs) != len(set(self.decoder_codecs)):
            raise ValueError("decoder offers must be unique")
        return self

    @model_serializer(mode="wrap")
    def serialize_profile(self, handler):
        profile = handler(self)
        if not self.decoder_codecs:
            profile.pop("decoder_codecs", None)
        return profile


class _WanRequestBase(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)

    session_id: DeviceSessionId
    idempotency_key: list[int] = Field(min_length=16, max_length=16)

    @field_validator("idempotency_key")
    @classmethod
    def validate_idempotency_key(cls, value: list[int]) -> list[int]:
        if any(isinstance(item, bool) or not 0 <= item <= 255 for item in value):
            raise ValueError("idempotency key is invalid")
        if value == [0] * 16:
            raise ValueError("idempotency key is invalid")
        return value

    @field_validator("requested_scopes", check_fields=False)
    @classmethod
    def validate_requested_scopes(
        cls, value: list[WanPermissionScopeV3]
    ) -> list[WanPermissionScopeV3]:
        if not 1 <= len(value) <= 32 or any(
            left >= right for left, right in zip(value, value[1:])
        ):
            raise ValueError("requested scopes are not normalized")
        return value


class DeviceSessionCreateIn(_WanRequestBase):
    target_device_id: PublicDeviceId
    access_mode: Literal["attended"]
    requested_scopes: list[WanPermissionScopeV3] = Field(min_length=1, max_length=32)
    requested_profile: WanMediaProfileV3 | None = None
    route_policy: Literal["relay_only", "direct_first"]


class DeviceSessionCanonicalRequest(_WanRequestBase):
    controller_device_id: PublicDeviceId
    target_device_id: PublicDeviceId
    access_mode: Literal["attended"]
    requested_scopes: list[WanPermissionScopeV3] = Field(min_length=1, max_length=32)
    requested_profile: WanMediaProfileV3 | None = None
    route_policy: Literal["relay_only", "direct_first"]


class DeviceSessionOut(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)

    session_id: DeviceSessionId
    request: DeviceSessionCanonicalRequest
    request_commitment: Annotated[
        str, Field(pattern=r"^[0-9a-f]{64}$", min_length=64, max_length=64)
    ]
    status: Literal["requested", "approved", "rejected", "expired", "closed", "revoked"]
    approved_scopes: list[WanPermissionScopeV3] | None = None
    approved_profile: WanMediaProfileV3 | None = None
    policy_revision: int | None = None
    policy_expires_at: datetime | None = None
    grant_expires_at: datetime | None = None
    active_relay_generation: int | None = Field(default=None, ge=0)
    authority_kind: Literal["temporary_password"] | None = None
    temporary_access_generation: int | None = Field(default=None, ge=1)
    target_auth_version: int | None = Field(default=None, ge=1)

    @model_serializer(mode="wrap")
    def compatible_authority(self, handler):
        data = handler(self)
        if self.authority_kind is None:
            for key in ("authority_kind", "temporary_access_generation", "target_auth_version"):
                data.pop(key, None)
        return data


class DeviceSessionApprovalIn(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)

    approved_scopes: list[WanPermissionScopeV3] = Field(min_length=1, max_length=32)
    approved_profile: WanMediaProfileV3 | None

    @field_validator("approved_scopes")
    @classmethod
    def validate_approved_scopes(
        cls, value: list[WanPermissionScopeV3]
    ) -> list[WanPermissionScopeV3]:
        if any(left >= right for left, right in zip(value, value[1:])):
            raise ValueError("approved scopes are not normalized")
        return value


class DeviceSessionTransitionIn(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)
